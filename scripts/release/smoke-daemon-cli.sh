#!/usr/bin/env bash
# Exercise the freshly staged Linux x64 daemon and CLI together with no external network.
set -euo pipefail

fail() { printf 'daemon CLI smoke: %s\n' "$*" >&2; exit 1; }
[[ $# == 1 ]] || fail "usage: bash scripts/release/smoke-daemon-cli.sh STAGED_DIRECTORY"
case "$(uname -s):$(uname -m)" in Linux:x86_64) ;; *) fail "requires Linux x86_64";; esac
command -v bwrap >/dev/null || fail "requires Bubblewrap with network namespace support"
stage="$(realpath -- "$1")"
[[ -d "$stage" && "${stage##*/}" == burrata-daemon-linux-x64-* ]] || fail "expected the freshly staged Linux x64 archive directory"

mounts=()
for binary in burrata-daemon burrata-cli; do
    [[ -f "$stage/$binary" && -x "$stage/$binary" && ! -L "$stage/$binary" ]] ||
        fail "expected an executable $binary in the staged directory"
    mounts+=(--ro-bind "$stage/$binary" "/staged/$binary")
done
for assets in web tools youtube-support; do
    [[ -d "$stage/$assets" && ! -L "$stage/$assets" ]] || fail "missing staged $assets directory"
    mounts+=(--ro-bind "$stage/$assets" "/staged/$assets")
done
for path in /bin /lib /lib64; do
    if [[ -L "$path" ]]; then
        mounts+=(--symlink "$(readlink -- "$path")" "$path")
    elif [[ -d "$path" ]]; then
        mounts+=(--ro-bind "$path" "$path")
    fi
done

scratch="$(mktemp -d)"
trap 'rm -rf -- "$scratch"' EXIT
mkdir -m 700 "$scratch"/{home,config,cache,data,state,runtime,tmp}

# Only system tools, the staged pair and its assets enter the sandbox. A
# separate network namespace leaves loopback for the private CLI connection.
timeout --kill-after=5s 75s bwrap --unshare-all --die-with-parent --new-session --clearenv \
    --ro-bind /usr /usr --ro-bind-try /etc/ld.so.cache /etc/ld.so.cache \
    --dev /dev --proc /proc --dir /staged --bind "$scratch" /smoke --chdir /smoke \
    "${mounts[@]}" \
    --setenv PATH /usr/bin:/bin --setenv LANG C.UTF-8 --setenv HOME /smoke/home \
    --setenv XDG_CONFIG_HOME /smoke/config --setenv XDG_CACHE_HOME /smoke/cache \
    --setenv XDG_DATA_HOME /smoke/data --setenv XDG_STATE_HOME /smoke/state \
    --setenv XDG_RUNTIME_DIR /smoke/runtime --setenv TMPDIR /smoke/tmp \
    -- /bin/bash -s <<'INNER'
set -euo pipefail
fail() { printf 'daemon CLI smoke: %s\n' "$*" >&2; exit 1; }

daemon_version="$(/staged/burrata-daemon --version)"
cli_version="$(/staged/burrata-cli --version)"
[[ "$daemon_version" == burrata-daemon\ * && "$cli_version" == "burrata-cli ${daemon_version#burrata-daemon }" ]] ||
    fail "staged daemon and CLI versions differ"
printf '%s\n' "$daemon_version" "$cli_version"
/staged/burrata-cli help > cli-help.txt
grep -Fq 'tui [--control] [--line]' cli-help.txt || fail "staged CLI has no terminal command"

coproc TUI {
    /staged/burrata-cli tui --line --start-local /smoke/profile > tui.txt
}
tui_pid="$TUI_PID"
tui_input="${TUI[1]}"

# The first rendered screen follows discovery and initial attachment.
for ((attempt=0; attempt<250; attempt++)); do
    if grep -Fq 'Owned local daemon 127.0.0.1:' tui.txt 2>/dev/null; then
        break
    fi
    kill -0 "$tui_pid" 2>/dev/null || fail "the private terminal exited during startup"
    sleep 0.1
done
grep -Eq '^Burrata +Owned local daemon 127\.0\.0\.1:[0-9]+ +Read-only$' tui.txt ||
    fail "the private read-only terminal did not attach"

/staged/burrata-cli --data-dir /smoke/profile --read-only --raw call library_stats > library.json
grep -Eq '"tracks":0([,}])' library.json || fail "the private profile did not report an empty library"

printf 'help\nquit\n' >&"$tui_input"
wait "$tui_pid"
grep -Fq 'library | search TITLE | playlists | queue' tui.txt || fail "the line terminal did not handle help"
[[ ! -e profile/automation.json && ! -e profile/automation-read.json ]] ||
    fail "the owned daemon did not remove its discovery files"
printf '%s\n' 'Packaged CLI attached to a private daemon and shut it down cleanly.'
INNER
