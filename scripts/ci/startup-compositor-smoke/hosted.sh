#!/usr/bin/env bash
set -euo pipefail

[[ "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata &&
   "${GITHUB_REF:-}" == refs/heads/codex-paired-populated-startup-held &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch &&
   "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_JOB:-}" == startup-compositor-smoke &&
   "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == X64 &&
   "${ImageOS:-}" == ubuntu22 && "${ImageVersion:-}" == 20261129.378.1 &&
   "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ &&
   "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" &&
   "${HELD_SMOKE_SHA:-}" == "$GITHUB_SHA" &&
   "$(git rev-parse HEAD)" == "$GITHUB_SHA" ]]
[[ -z "$(git status --porcelain --untracked-files=no)" ]]
here="$(cd "$(dirname "$0")" && pwd)"
(cd "$here" && sha256sum --strict -c PAYLOAD.SHA256)

scratch="$(mktemp -d -- "$RUNNER_TEMP/compositor-smoke-build.XXXXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
[[ "$(df -PB1 "$scratch" | awk 'NR == 2 { print $4 }')" -ge 4000000000 ]]

snapshot=https://snapshot.ubuntu.com/ubuntu/20261201T000000Z
sources="$scratch/frozen.list"
printf 'deb [arch=amd64 signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg check-valid-until=no] %s %s main universe\n' \
  "$snapshot" jammy "$snapshot" jammy-updates "$snapshot" jammy-security > "$sources"
mkdir -p "$scratch/lists/partial"
apt_opts=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=-
          -o "Dir::State::lists=$scratch/lists" -o Acquire::Retries=0)
sudo -n apt-get "${apt_opts[@]}" update
packages=()
while IFS= read -r name; do
  [[ "$name" =~ ^[a-z0-9][a-z0-9.+-]+$ ]]
  version=$(apt-cache "${apt_opts[@]}" -o Dir::State::status=/dev/null policy "$name" |
    awk '/Candidate:/ { print $2; exit }')
  [[ -n "$version" && "$version" != "(none)" ]]
  packages+=("$name=$version")
done < "$here/dependencies.txt"
printf 'Frozen direct input %s\n' "${packages[@]}"
sudo -n apt-get "${apt_opts[@]}" install -y --no-install-recommends --no-remove "${packages[@]}"
for item in "${packages[@]}"; do
  [[ "$(dpkg-query -W -f '${Version}' "${item%%=*}")" == "${item#*=}" ]]
done
dpkg-query -W -f '${binary:Package}=${Version}\n' | LC_ALL=C sort | sha256sum

commit=2e543aef219b3efc80ce23660fcce64cbcfaed41
curl --fail --silent --show-error --location --max-time 45 --max-filesize 5000000 \
  "https://codeload.github.com/wayland-mirror/weston/tar.gz/$commit" -o "$scratch/weston.tar.gz"
printf '%s  %s\n' 7d4537530ed131ae06cf693d81bdc8746ae5ef0b3e4c531dd2e8401bb897f62e \
  "$scratch/weston.tar.gz" | sha256sum -c -
mkdir "$scratch/src"
tar -xzf "$scratch/weston.tar.gz" -C "$scratch/src" --strip-components=1
for patch in weston-held-frame.patch smoke-observers.patch; do
  git -C "$scratch/src" apply --check --whitespace=error "$here/$patch"
  git -C "$scratch/src" apply --whitespace=error "$here/$patch"
done
meson setup "$scratch/build" "$scratch/src" --prefix "$scratch/prefix" --libdir lib --wrap-mode=nodownload \
  -Dbackend-headless=true -Dbackend-default=headless -Dbackend-drm=false -Dbackend-rdp=false \
  -Dbackend-wayland=false -Dbackend-x11=false -Drenderer-gl=false -Dxwayland=false \
  -Dsystemd=false -Dremoting=false -Dpipewire=false -Dscreenshare=false \
  -Dshell-desktop=false -Dshell-fullscreen=false -Dshell-ivi=false -Dshell-kiosk=true \
  -Dcolor-management-lcms=false -Dcolor-management-colord=false -Dlauncher-logind=false \
  -Dimage-jpeg=false -Dimage-webp=false -Ddemo-clients=false -Dsimple-clients= -Dtools= \
  -Dresize-pool=false -Dwcap-decode=false -Dtest-gl-renderer=false
ninja -C "$scratch/build" -j2
ninja -C "$scratch/build" install
protocol="$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml"
wayland-scanner client-header "$protocol" "$scratch/xdg-shell-client-protocol.h"
wayland-scanner private-code "$protocol" "$scratch/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I "$scratch" "$here/client.c" "$scratch/xdg-shell-protocol.c" \
  $(pkg-config --cflags --libs wayland-client) -o "$scratch/client"
PYTHONPATH="$here" python3 -B -m unittest discover -s "$here" -p test_smoke.py -q
export BURRATA_REVIEWED_SMOKE=1
export BURRATA_SMOKE_LIBDIR="$scratch/prefix/lib"
timeout --kill-after=10s 50s python3 -B "$here/smoke.py" "$scratch/prefix/bin/weston" "$scratch/client"
