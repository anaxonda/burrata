#!/usr/bin/env bash
set -Eeuo pipefail
stage=workflow-identity
trap 'status=$?; printf "COMPOSITOR_SMOKE_FAILURE stage=%s exit=%s\n" "$stage" "$status" >&2; exit "$status"' ERR

verify_snapshot() {
  local lists=$1 manifest=$2 expected path pocket digest
  local -a downloaded
  for pocket in jammy jammy-updates jammy-security; do
    expected=$(awk -v p="$pocket/InRelease" '$2 == p { print $1 }' "$manifest")
    [[ "$expected" =~ ^[0-9a-f]{64}$ ]]
    downloaded=("$lists"/*_dists_"$pocket"_InRelease)
    [[ "${#downloaded[@]}" == 1 && -f "${downloaded[0]}" ]]
    path=${downloaded[0]}
    digest=$(sha256sum "$path")
    [[ "${digest%% *}" == "$expected" ]]
    printf 'Frozen signed metadata %s %s\n' "$pocket" "$expected"
  done
}

[[ "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_REPOSITORY:-}" == anaxonda/burrata &&
   "${GITHUB_REF:-}" == refs/heads/codex-paired-populated-startup-held &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch &&
   "${GITHUB_RUN_ATTEMPT:-}" == 1 &&
   "${GITHUB_JOB:-}" == startup-compositor-smoke &&
   "${GITHUB_SHA:-}" =~ ^[0-9a-f]{40}$ &&
   "${GITHUB_WORKFLOW_SHA:-}" == "$GITHUB_SHA" &&
   "${HELD_SMOKE_SHA:-}" == "$GITHUB_SHA" &&
   "$(git rev-parse HEAD)" == "$GITHUB_SHA" ]]
[[ -z "$(git status --porcelain --untracked-files=no)" ]]
stage=runner-platform
[[ "${ImageVersion:-}" =~ ^[0-9]{8}\.[0-9]+\.[0-9]+$ ]]
printf 'Runner image ubuntu-22.04 %s\n' "$ImageVersion"
[[ "${RUNNER_OS:-}" == Linux && "${RUNNER_ARCH:-}" == X64 &&
   "${ImageOS:-}" == ubuntu22 && "$(uname -m)" == x86_64 ]]
. /etc/os-release
[[ "$ID" == ubuntu && "$VERSION_ID" == 22.04 && "$VERSION_CODENAME" == jammy ]]
stage=runner-capabilities
for tool in git bash curl python3 apt-get apt-cache dpkg-query sudo sha256sum tar timeout; do
  command -v "$tool" >/dev/null
done
[[ "$(dpkg --print-architecture)" == amd64 && -r /usr/share/keyrings/ubuntu-archive-keyring.gpg &&
   -n "${RUNNER_TEMP:-}" && -d "$RUNNER_TEMP" && -w "$RUNNER_TEMP" ]]
sudo -n true
stage=runner-git
runner_git=$(command -v git)
[[ "$runner_git" == /usr/bin/git ]]
"$runner_git" --version
runner_git_digest=$(sha256sum "$runner_git")
stage=payload-hashes
here="$(cd "$(dirname "$0")" && pwd)"
(cd "$here" && sha256sum --strict -c PAYLOAD.SHA256)

stage=disk-admission
scratch="$(mktemp -d -- "$RUNNER_TEMP/compositor-smoke-build.XXXXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
[[ "$(df -PB1 "$scratch" | awk 'NR == 2 { print $4 }')" -ge 4000000000 ]]

stage=signed-snapshot
snapshot=https://snapshot.ubuntu.com/ubuntu/20261201T000000Z
sources="$scratch/frozen.list"
printf 'deb [arch=amd64 signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg check-valid-until=no] %s %s main universe\n' \
  "$snapshot" jammy "$snapshot" jammy-updates "$snapshot" jammy-security > "$sources"
mkdir -p "$scratch/lists/partial"
apt_opts=(-o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=-
          -o "Dir::State::lists=$scratch/lists" -o Acquire::Retries=0)
sudo -n apt-get "${apt_opts[@]}" -o APT::Update::Error-Mode=any update
verify_snapshot "$scratch/lists" "$here/dependency-snapshot-metadata.sha256"
stage=dependency-resolution
packages=()
while IFS= read -r name; do
  [[ "$name" =~ ^[a-z0-9][a-z0-9.+-]+$ ]]
  version=$(apt-cache "${apt_opts[@]}" -o Dir::State::status=/dev/null policy "$name" |
    awk '/Candidate:/ { print $2; exit }')
  [[ -n "$version" && "$version" != "(none)" ]]
  packages+=("$name=$version")
done < "$here/dependencies.txt"
printf 'Frozen direct input %s\n' "${packages[@]}"
stage=dependency-closure
export LC_ALL=C
install_args=(install --no-install-recommends --no-remove "${packages[@]}")
sudo -n apt-get "${apt_opts[@]}" --simulate "${install_args[@]}" | tee "$scratch/apt-plan"
if grep -Eq '^(Inst|Remv|Purg|Conf) (git|git-man)(:[^ ]+)?([[:space:]]|$)' "$scratch/apt-plan"; then
  printf 'Frozen dependency transaction would alter runner Git\n' >&2
  false
fi
stage=dependency-install
sudo -n apt-get "${apt_opts[@]}" -y "${install_args[@]}"
stage=dependency-readback
for item in "${packages[@]}"; do
  [[ "$(dpkg-query -W -f '${Version}' "${item%%=*}")" == "${item#*=}" ]]
done
dpkg-query -W -f '${binary:Package}=${Version}\n' | LC_ALL=C sort | sha256sum

[[ "$(sha256sum "$runner_git")" == "$runner_git_digest" ]]
stage=source-archive
commit=2e543aef219b3efc80ce23660fcce64cbcfaed41
curl --fail --silent --show-error --location --max-time 45 --max-filesize 5000000 \
  "https://codeload.github.com/wayland-mirror/weston/tar.gz/$commit" -o "$scratch/weston.tar.gz"
printf '%s  %s\n' 7d4537530ed131ae06cf693d81bdc8746ae5ef0b3e4c531dd2e8401bb897f62e \
  "$scratch/weston.tar.gz" | sha256sum -c -
mkdir "$scratch/src"
tar -xzf "$scratch/weston.tar.gz" -C "$scratch/src" --strip-components=1
stage=source-patches
export GIT_CEILING_DIRECTORIES="$scratch"
if "$runner_git" -C "$scratch/src" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  printf 'Detached Weston source unexpectedly belongs to a Git worktree\n' >&2
  false
fi
for patch in weston-held-frame.patch smoke-observers.patch; do
  "$runner_git" -C "$scratch/src" apply --check --whitespace=error "$here/$patch"
  "$runner_git" -C "$scratch/src" apply --whitespace=error "$here/$patch"
done
stage=weston-configure
meson setup "$scratch/build" "$scratch/src" --prefix "$scratch/prefix" --libdir lib --wrap-mode=nodownload \
  -Dbackend-headless=true -Dbackend-default=headless -Dbackend-drm=false -Dbackend-rdp=false \
  -Dbackend-wayland=false -Dbackend-x11=false -Drenderer-gl=false -Dxwayland=false \
  -Dsystemd=false -Dremoting=false -Dpipewire=false -Dscreenshare=false \
  -Dshell-desktop=false -Dshell-fullscreen=false -Dshell-ivi=false -Dshell-kiosk=true \
  -Dcolor-management-lcms=false -Dcolor-management-colord=false -Dlauncher-logind=false \
  -Dimage-jpeg=false -Dimage-webp=false -Ddemo-clients=false -Dsimple-clients= -Dtools= \
  -Dresize-pool=false -Dwcap-decode=false -Dtest-gl-renderer=false
stage=weston-build
ninja -C "$scratch/build" -j2
grep -Fx '#define BUILD_ID "10.0.5"' "$scratch/build/git-version.h"
ninja -C "$scratch/build" install
stage=synthetic-client-build
protocol="$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml"
wayland-scanner client-header "$protocol" "$scratch/xdg-shell-client-protocol.h"
wayland-scanner private-code "$protocol" "$scratch/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I "$scratch" "$here/client.c" "$scratch/xdg-shell-protocol.c" \
  $(pkg-config --cflags --libs wayland-client) -o "$scratch/client"
stage=inert-smoke-tests
PYTHONPATH="$here" python3 -B -m unittest discover -s "$here" -p test_smoke.py -q
stage=synthetic-compositor-sessions
export BURRATA_REVIEWED_SMOKE=1
export BURRATA_SMOKE_LIBDIR="$scratch/prefix/lib"
timeout --kill-after=10s 50s python3 -B "$here/smoke.py" "$scratch/prefix/bin/weston" "$scratch/client"
