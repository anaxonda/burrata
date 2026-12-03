# Source only inside the held diagnostic worker or by inert tests.
apt_error_class() {
  local log="$1"
  if [[ ! -f "$log" ]]; then printf '%s\n' unavailable; return; fi
  LC_ALL=C tail -c 65536 -- "$log" | awk '
    /dpkg was interrupted|dpkg frontend lock|Unable to acquire the dpkg/ {state=1}
    /unmet dependencies|Unable to correct problems|but it is not installable|but it is not going to be installed/ {solver=1}
    /Unable to fetch|Failed to fetch|[Cc]ould not open file|Unable to locate package|not a Debian format archive/ {archives=1}
    /Sub-process .*dpkg.* returned an error|dpkg: error processing|post-installation script/ {package=1}
    END {
      n=state+solver+archives+package
      if (n>1) print "multiple-apt-classes"
      else if (state) print "dpkg-state"
      else if (solver) print "dependency-resolution"
      else if (archives) print "archive-acquisition"
      else if (package) print "dpkg-package-error"
      else print "unclassified-apt-error"
    }'
}

apt_worker_receipt() {
  local status="$1" stage="$2" classification=not-applicable final=false
  if [[ "$stage" == install-offline ]]; then
    classification="$(apt_error_class /work/install.log)"
  elif [[ "$stage" == inventory-verified ]]; then
    final=true
  fi
  printf '{"schema":"burrata.pulse-apt-stage-worker.v1","exitCode":%s,"stage":"%s","aptClass":"%s","finalInventoryVerified":%s,"roleStarted":false}\n' \
    "$status" "$stage" "$classification" "$final" > /out/apt-stage.json
}

apt_observe_worker_status() {
  local cid="$1" attach="$2" capture_status="$3" capture="$4" state size
  if [[ "$capture_status" == 0 ]] &&
      state="$(timeout --kill-after=3s 10s docker inspect         --format '{{.State.Status}}|{{.State.ExitCode}}' "$cid")" &&
      [[ "$state" == "exited|$attach" ]] &&
      size="$(wc -c < "$capture")" && [[ "$size" -le 16384 ]]; then
    printf '%s\n' "$attach"
  else
    printf '%s\n' unverified
  fi
}
