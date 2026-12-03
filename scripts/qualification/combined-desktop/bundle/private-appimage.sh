#!/usr/bin/env bash
set -euo pipefail
umask 077
cd -- "$(dirname -- "$0")"
sha256sum --check --strict COMPONENTS.sha256 >&2
runtime_max=155
# Disabled until the exact hosted workflow receives execution approval.
[[ "${BURRATA_COMBINED_HOSTED_REVIEW_APPROVED:-}" == 1 && "${GITHUB_ACTIONS:-}" == true &&
   "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 ]]
[[ "${BURRATA_DESCRIPTION_HELD_REVIEW_APPROVED:-}" == 1 ]]
[[ "$#" == 4 ]]
payload="$(realpath -- "$1")"
combined_pins="$(realpath -- "$2")"
collection_marker="$4"
[[ "$payload" == /var/tmp/burrata-combined-package.*/extraction/squashfs-root &&
   "$collection_marker" == "${payload%/extraction/squashfs-root}/collection-confirmed" &&
   ! -e "$collection_marker" && ! -L "$collection_marker" ]]
[[ -d "$payload" && -f "$combined_pins" ]]
[[ "$3" =~ ^[0-9a-f]{64}$ ]]
test "$(sha256sum "$combined_pins" | cut -d' ' -f1)" = "$3"
python3 -B "$PWD/admit.py" "$payload" "$combined_pins"
runtime_base=/var/tmp
# Budget two GiB for private resource unpacking, caches and scratch.
reserve_bytes=$((4 * 1024**3))
unpack_budget_bytes=$((2 * 1024**3))
check_resources() {
  test "$(findmnt -T "$runtime_base" -n -o FSTYPE)" = ext4
  test "$(df -B1 --output=avail "$runtime_base" | tail -1)" -ge "$((reserve_bytes + unpack_budget_bytes))"
  awk '/^MemAvailable:/ { if ($2 < 5705728) exit 1; found=1 } END { if (!found) exit 1 }' /proc/meminfo
}
check_resources
for dependency in pulseaudio pactl weston weston-info dbus-daemon dbus-send bwrap systemd-run systemctl; do
  command -v "$dependency" >/dev/null
done
/usr/bin/python3 -I -B - <<'GI'
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
assert callable(Atspi.Value.get_current_value)
assert callable(Atspi.Value.get_minimum_value)
assert callable(Atspi.Value.get_maximum_value)
assert callable(Atspi.Accessible.get_relation_set)
GI
product_dir="${DOWNLOADS_PRODUCT:?exact product checkout required}"
test "$(git -C "$product_dir" rev-parse HEAD)" = bdc1de64e03d770214338cc7bcd04fb7a6e973c3
test "$(git -C "$product_dir" rev-parse HEAD:scripts/release/smoke-installed.py)" = 6f6ac4b7b6bcfbee5a9f1d3271f5e2758bbc791e
registry="$(dpkg-query -L at-spi2-core | awk '/\/at-spi2-registryd$/ {print}')"
[[ "$registry" == /usr/lib*/* && "$registry" != *$'\n'* && -x "$registry" ]]
systemctl --user show-environment >/dev/null
test -x /lib64/ld-linux-x86-64.so.2
bwrap --unshare-all --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 /usr/bin/true
stage="$(mktemp -d "$runtime_base/burrata-private-downloads-render.XXXXXX")"
host="$PWD/fixture-host.py"
worker=
# BEGIN STAGE LIFECYCLE
stage_deletable=1
cleanup_stage() {
  python3 -B "$PWD/track_info_seed.py" cleanup "$stage" || return 1
  rm -rf -- "$stage"
}
stop_worker() {
  if [[ -n "$worker" ]]; then
    kill "$worker" 2>/dev/null || true
    wait "$worker" 2>/dev/null || true
    worker=
  fi
}
stage_on_exit() {
  stop_worker
  if [[ "$stage_deletable" == 1 ]]; then
    cleanup_stage
  else
    printf 'Retained private stage because unit collection was unconfirmed (%s, %s).\n' "$unit" "$stage" >&2
  fi
}
stage_interrupt() {
  trap '' INT TERM
  stop_worker
  systemctl --user stop "$unit" >/dev/null 2>&1 || true
  # A signal can interrupt the starter before registration. Preserve the stage
  # even if the manager currently reports that no such unit exists.
  exit 130
}
confirm_stage_collection() {
  local state tick
  [[ -f "$stage/state/runtime/unit-entered" ]] || return 1
  for tick in {1..40}; do
    if state="$(systemctl --user show "$unit" --property=LoadState,ActiveState,MainPID --no-pager)" &&
       grep -qx 'LoadState=not-found' <<<"$state" &&
       grep -qx 'ActiveState=inactive' <<<"$state" &&
       grep -qx 'MainPID=0' <<<"$state"; then
      stage_deletable=1
      return 0
    fi
    sleep .1
  done
  return 1
}
trap stage_on_exit EXIT
# END STAGE LIFECYCLE
python3 -B "$host" seed "$stage"
python3 -B "$PWD/history_seed.py" "$stage" "$combined_pins"
python3 -B "$PWD/search_seed.py" "$stage" "$combined_pins"
python3 -B "$PWD/musicbrainz_artist_seed.py" "$stage" "$combined_pins"
python3 -B "$PWD/playlist_seed.py" "$stage" "$combined_pins"
python3 -B "$PWD/track_info_seed.py" append "$stage" "$combined_pins"
mkdir -m 700 "$stage/input" "$stage"/state/{home,config,cache,state,tmp,runtime}
mkdir -p "$stage/input/scripts/release"
test "$(findmnt -T "$payload" -n -o FSTYPE)" = ext4
cp -- "$combined_pins" "$stage/input/combined-pins.json"
cp -- observe.py receipt.schema.json downloads_lane.py owned_session.py packaged_driver.py \
  private_actor.py startup-projector.py bootstrap-primitives.py runtime-hash.py downloads-route.py \
  downloads.py panel-owner.py downloads-render-actor.py downloads-status-description.py mcp-client.py "$stage/input/"
cp -- actor_admission.py track-info-contract.py owned_paint.py main-ui-capture.py scroll-capture.py scroll-paint.py "$stage/input/"
cp -r -- routes "$stage/input/routes"
cp -- stage_description.py description_input.py "$stage/input/"
python3 -I -B stage_description.py seed "$stage"
cp -- inner_bootstrap.py "$stage/input/bootstrap.py"
# The AX-only scope requires an owned null sink, with no latency or playback test.
git -C "$product_dir" show HEAD:scripts/release/smoke-installed.py |
  sed 's/ channels=2 norewinds=1"/ channels=2"/' > "$stage/input/scripts/release/smoke.py"
printf '%s\n' "$registry" > "$stage/input/atspi-registry"
printf 'fixture:x:%s:%s:Fixture:/state/home:/usr/bin/bash\n' "$(id -u)" "$(id -g)" > "$stage/input/passwd"
printf 'fixture:x:%s:\n' "$(id -g)" > "$stage/input/group"
cat > "$stage/input/bus.conf" <<'BUS'
<busconfig>
  <type>session</type>
  <listen>unix:path=/run/private/session-bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow own="*"/>
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
  </policy>
</busconfig>
BUS
sed 's|<type>session</type>|<type>accessibility</type>|; s|/run/private/session-bus|/run/private/track-atspi|'   "$stage/input/bus.conf" > "$stage/input/atspi.conf"
cat > "$stage/input/run.py" <<'PY'
import importlib.util
import json
import os
import re
import socket
from pathlib import Path
import subprocess
import time

Path("/state/runtime/unit-entered").touch(exist_ok=False)
subprocess.run(["/usr/bin/python3", "-I", "-B", "/input/stage_description.py",
                "verify-isolation"], check=True, timeout=4)

spec = importlib.util.spec_from_file_location("smoke", "/input/scripts/release/smoke.py")
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)
temp = Path("/state")
env = dict(os.environ)
assert not (set(env) & {"DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS",
                        "DBUS_SYSTEM_BUS_ADDRESS", "PULSE_SERVER", "BURRATA_AUTOMATION_FILE"})
for path in ("/home", "/run/user", "/run/dbus/system_bus_socket", "/dev/snd"):
    assert not Path(path).exists()
for key, value in {"HOME": "/state/home", "XDG_DATA_HOME": "/state/data",
                   "XDG_CONFIG_HOME": "/state/config", "XDG_CACHE_HOME": "/state/cache",
                   "XDG_STATE_HOME": "/state/state", "TMPDIR": "/state/tmp"}.items():
    assert env[key] == value
assert os.path.samefile("/state/tmp", "/tmp")
assert os.path.samefile("/state/runtime", "/run/private")
assert {name for _, name in socket.if_nameindex()} == {"lo"}
owned = []
phase = "audio"
try:
    owned.append(smoke.start_linux_audio(env, temp))
    runtime = temp / "pulse-runtime"
    pulse = runtime / "native"
    assert runtime.stat().st_mode & 0o777 == 0o700 and pulse.is_socket()
    assert env["PULSE_SERVER"] == f"unix:{pulse}"
    for kind, expected in (("sinks", "burrata_smoke"), ("sources", "burrata_smoke.monitor")):
        rows = smoke.run(["/usr/bin/pactl", f"--server=unix:{pulse}", "list", "short", kind],
                         env=env, timeout=5).stdout.decode().splitlines()
        assert len(rows) == 1 and rows[0].split("\t")[1] == expected
    phase = "weston"
    weston = smoke.start_headless_weston(env, temp)
    owned.append(weston)
    display = runtime / env["WAYLAND_DISPLAY"]
    assert display.is_socket()
    protocol = smoke.run(["/usr/bin/weston-info"], env=env, timeout=5).stdout
    assert b"wl_compositor" in protocol and b"wl_shm" in protocol
    phase = "session-bus"
    bus = Path("/run/private/session-bus")
    with (temp / "bus.log").open("wb") as log:
        owned.append(subprocess.Popen(
            ["/usr/bin/dbus-daemon", "--nofork", "--config-file=/input/bus.conf"],
            stdout=log, stderr=log, stdin=subprocess.DEVNULL, env=env, start_new_session=True,
        ))
    for _ in range(60):
        if bus.is_socket():
            break
        assert owned[-1].poll() is None
        time.sleep(.05)
    assert bus.is_socket()
    result = smoke.run(["/usr/bin/dbus-send", f"--bus=unix:path={bus}", "--print-reply",
                        "--dest=org.freedesktop.DBus", "/org/freedesktop/DBus",
                        "org.freedesktop.DBus.ListActivatableNames"], env=env, timeout=5).stdout
    assert b"array [" in result
    assert all(name == b"org.freedesktop.DBus" for name in re.findall(rb'string "([^"]+)"', result))
    if Path("/input/atspi.conf").is_file():
        phase = "private-atspi"
        a11y = Path("/run/private/track-atspi")
        env["AT_SPI_BUS_ADDRESS"] = f"unix:path={a11y}"
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
        for command, condition in (
            (["/usr/bin/dbus-daemon", "--nofork", "--config-file=/input/atspi.conf"], a11y.is_socket),
            ([Path("/input/atspi-registry").read_text().strip()], None),
        ):
            child = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                     stdin=subprocess.DEVNULL, env=env, start_new_session=True)
            owned.append(child)
            for _ in range(60):
                assert child.poll() is None
                if condition is not None:
                    if condition():
                        break
                else:
                    query = subprocess.run(
                        ["/usr/bin/dbus-send", f"--bus=unix:path={a11y}", "--print-reply",
                         "--dest=org.freedesktop.DBus", "/org/freedesktop/DBus",
                         "org.freedesktop.DBus.GetConnectionUnixProcessID", "string:org.a11y.atspi.Registry"],
                        env=env, capture_output=True, timeout=2)
                    if query.returncode == 0 and query.stdout.split()[-2:] == [b"uint32", str(child.pid).encode()]:
                        break
                time.sleep(.05)
            else:
                raise AssertionError("Private accessibility service not ready")
    phase = "private-app-bootstrap"
    namespace = {"__name__": "combined_bootstrap"}
    exec(compile(Path("/input/bootstrap.py").read_bytes(), "/input/bootstrap.py", "exec"), namespace)
    evidence = namespace["bootstrap"](env, weston, protocol)
except Exception:
    failure = {"passed": False, "failedPhase": phase}
    if phase == "private-app-bootstrap":
        failure["bootstrapPhase"] = namespace.get("bootstrap_phase", "bootstrap-load")
        if namespace.get("render_failure"):
            failure["downloadsDescriptionFailure"] = namespace["render_failure"]
    print(json.dumps(failure), flush=True)
    raise SystemExit(1)
finally:
    failures = []
    for child in reversed(owned):
        try:
            smoke.stop_process(child, temp)
        except Exception:
            failures.append(True)
    assert not failures and all(child.poll() is not None for child in owned), "Owned teardown failed"
for socket in (pulse, display, bus, Path("/run/private/track-atspi")):
    assert not socket.exists(), "Owned socket remains"
print(json.dumps({"phase": "complete", "receipt": evidence}), flush=True)
PY
check_resources
unit="burrata-private-downloads-render-$(cat /proc/sys/kernel/random/uuid).service"
trap stage_interrupt INT TERM
stage_deletable=0
python3 -I -B "$host" insert-on-ready "$stage" >/dev/null 2>&1 &
worker=$!
set +e
systemd-run --user --wait --pipe --quiet --collect --unit="$unit" \
  --property=KillMode=control-group --property=MemoryMax=2500M --property=MemoryHigh=1988M \
  --property=MemorySwapMax=0 --property=RuntimeMaxSec="$runtime_max" --property=TimeoutStopSec=15 \
  /usr/bin/bwrap --unshare-all --die-with-parent --new-session --clearenv \
  --ro-bind /usr /usr --symlink usr/bin /bin --ro-bind /lib /lib --ro-bind /lib64 /lib64 \
  --proc /proc --dev /dev --dir /run --dir /etc \
  --ro-bind "$stage/input/passwd" /etc/passwd --ro-bind "$stage/input/group" /etc/group \
  --ro-bind "$stage/input/routes/hosts.synthetic" /etc/hosts \
  --ro-bind "$stage/input/routes/nsswitch.synthetic" /etc/nsswitch.conf \
  --bind "$stage/state" /state --bind "$stage/state/runtime" /run/private --bind "$stage/state/tmp" /tmp \
  --ro-bind "$stage/input" /input \
  --ro-bind "$payload" /pkg --ro-bind "$stage/fixture" /fixture \
  --chdir /state --setenv PATH /usr/bin:/bin --setenv LANG C.UTF-8 \
  --setenv HOME /state/home --setenv XDG_DATA_HOME /state/data --setenv XDG_CONFIG_HOME /state/config \
  --setenv XDG_CACHE_HOME /state/cache --setenv XDG_STATE_HOME /state/state \
  --setenv XDG_RUNTIME_DIR /run/private --setenv TMPDIR /state/tmp \
  -- /usr/bin/timeout --signal=TERM --kill-after=4s 140s /usr/bin/python3 -I -B /input/run.py > "$stage/combined-provisional.json"
result=$?
stop_worker
set -e
systemctl --user stop "$unit" >/dev/null 2>&1 || true
if ! confirm_stage_collection; then exit 1; fi
projected=
if [[ "$result" == 0 || "$result" == 124 ]]; then
  projected="$(/usr/bin/python3 -B "$PWD/select_provisional.py" "$stage/combined-provisional.json" "$combined_pins" "$result")" || result=1
fi
cleanup_stage
test ! -e "$stage"
trap - EXIT INT TERM
# Only this host shell can certify collection. The private mounts do not expose this path.
( set -o noclobber; printf 'collected\n' > "$collection_marker" )
if [[ -z "$projected" ]]; then exit "$((result == 0 ? 1 : result))"; fi
printf 'Owned transient unit collected and disk stage removed.\n' >&2
finalize_status=0
printf '%s' "$projected" | /usr/bin/python3 -B "$PWD/finalize.py" /dev/stdin "$combined_pins" collected || finalize_status=$?
if [[ "$result" == 124 ]]; then exit 124; fi
exit "$finalize_status"
