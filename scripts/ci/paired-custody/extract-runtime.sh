#!/bin/bash
# Overlay verified package data without handing the archive the merged-/usr aliases.
set -Eeuo pipefail
export LC_ALL=C
root=${1%/}
package=$2
expected=$3
[[ "$expected" =~ ^[0-9a-f]{64}$ && -f "$package" && ! -L "$package" ]]
printf '%s  %s\n' "$expected" "$package" | sha256sum --status -c -
loader="$root/lib64/ld-linux-x86-64.so.2"
timeout_bin="$root/usr/bin/timeout"
check_runtime() {
  local alias
  [[ -d "$root/usr" && ! -L "$root/usr" ]]
  for alias in bin sbin lib lib64; do
    [[ -L "$root/$alias" && "$(readlink "$root/$alias")" == "usr/$alias" &&
       -d "$root/usr/$alias" && ! -L "$root/usr/$alias" ]]
  done
  [[ "$(readlink -f "$loader")" == "$root/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2" &&
     -f "$loader" && -x "$loader" && -f "$timeout_bin" && -x "$timeout_bin" && ! -L "$timeout_bin" ]]
  "$loader" --verify "$timeout_bin"
  "$loader" --list "$timeout_bin" >/dev/null
}
trap 'code=$?; printf "PASSIVE_EXTRACT_REFUSED archive=%s exit=%s\n" "${package##*/}" "$code" >&2; exit "$code"' ERR
check_runtime
before=$(sha256sum "$loader" "$timeout_bin")

# Reject writes to guard objects and non-directory entries at the canonical roots.
# GNU tar quotes ambiguous names; a protected path must use its exact ordinary spelling.
timeout --kill-after=3s 60s dpkg-deb --fsys-tarfile "$package" |
  timeout --kill-after=3s 60s tar --list --verbose --numeric-owner --full-time --quoting-style=escape --file=- |
  awk '
    {
      kind=substr($1,1,1)
      path=$6
      sub(/^\.\//,"",path); sub(/\/$/,"",path)
      if (path ~ /(^|\/)\.\.?(\/|$)/ && path!="." || path ~ /^\// || path ~ /\/\// || index(path,"\\") ||
          path ~ /^(bin|sbin|lib|lib64|usr|usr\/(bin|sbin|lib|lib64)|usr\/lib\/x86_64-linux-gnu|lib\/x86_64-linux-gnu)$/ && kind!="d" ||
          path ~ /^(usr\/)?lib64\/ld-linux-x86-64\.so\.2(\/|$)/ ||
          path ~ /^(usr\/)?lib\/x86_64-linux-gnu\/ld-linux-x86-64\.so\.2(\/|$)/ ||
          path ~ /^(usr\/)?bin\/timeout(\/|$)/)
        bad=1
    }
    END { exit bad }
  '

# Transform member names and hardlink targets, leaving symbolic link values intact.
# Default tar extraction does not traverse unexpected directory symlinks.
timeout --kill-after=3s 60s dpkg-deb --fsys-tarfile "$package" |
  timeout --kill-after=3s 60s tar --extract --no-overwrite-dir --file=- --directory="${root:-/}" \
    --transform='flags=rh;s,^\(\./\)\?\(bin\|sbin\|lib\|lib64\)\(/\|$\),\1usr/\2\3,'
check_runtime
[[ "$(sha256sum "$loader" "$timeout_bin")" == "$before" ]]
