#!/usr/bin/env bash
set -euo pipefail
umask 077
held="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
[[ "$#" == 3 && "$1" == --admitted-hosted-track-info ]] || exit 2
[[ "${GITHUB_ACTIONS:-}" == true && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && "${GITHUB_RUN_ATTEMPT:-}" == 1 ]]
payload="$(realpath -- "$2")"
unit="$3"
[[ "$unit" =~ ^burrata-private-track-b-[0-9a-f-]{36}\.service$ ]]
product_dir="${TRACK_INFO_PRODUCT:?}"
test "$(git -C "$product_dir" rev-parse HEAD)" = 292e800c8672ed01dc7e41a422a6d6350efeb17c
test "$(git -C "$product_dir" rev-parse 'HEAD^{tree}')" = 555999c339c8c1fbf312e2897bcf2f5c4e418cae
runtime_max=120
panel=1
proof=track-info
registry="$(dpkg-query -L at-spi2-core | awk '/\/at-spi2-registryd$/ {print}')"
[[ "$registry" == /usr/lib*/* && "$registry" != *$'\n'* && -x "$registry" ]]
check_resources() {
  /usr/bin/python3 -I -B "$held/hosted.py" --resources
}
check_resources
stage="$(mktemp -d "/var/tmp/${unit%.service}.XXXXXX")"
track_importer="$held/seed/import_stage.py"
# BEGIN STAGE LIFECYCLE
stage_deletable=1
cleanup_stage() {
  if [[ "$proof" == track-info && -d "$stage/fixture/track-info/denied" ]]; then
    python3 -B "$track_importer" cleanup "$stage" >/dev/null 2>&1 || return
  fi
  rm -rf -- "$stage"
}
stage_on_exit() {
  if [[ "$stage_deletable" == 1 ]]; then
    cleanup_stage
  else
    printf 'Retained private stage because teardown or acceptance was unverified (%s, %s).\n' "$unit" "$stage" >&2
  fi
}
stage_interrupt() {
  trap '' INT TERM
  /usr/bin/timeout -k 2 18 /usr/bin/systemctl --user stop "$unit" >/dev/null 2>&1 || true
  # A signal can interrupt the starter before registration. Preserve the stage
  # even if the manager currently reports that no such unit exists.
  exit 130
}
confirm_stage_collection() {
  local state tick
  /usr/bin/python3 -I -B "$held/teardown.py" entry "$stage/state/runtime/unit-entered" "$unit" || return 1
  for tick in {1..40}; do
    if state="$(/usr/bin/timeout -k 1 1 /usr/bin/systemctl --user show "$unit" --property=LoadState,ActiveState,MainPID --no-pager)" &&
       /usr/bin/python3 -I -B "$held/teardown.py" manager <<<"$state"; then
      return 0
    fi
    sleep .1
  done
  return 1
}
trap stage_on_exit EXIT
# END STAGE LIFECYCLE
mkdir -m 700 "$stage"/{input,state,fixture} "$stage"/state/{home,data,config,cache,state,tmp,runtime}
mkdir -p "$stage/input/scripts/release"
python3 -B "$track_importer" import "$stage"
cp "$held"/runtime/*.py "$stage/input/"
cp "$held/actor.py" "$stage/input/exact_b_escape_actor.py"
cp "$held/named-actor.py" "$stage/input/track_b_observe_actor.py"
cp "$held"/{stopped.py,db_snapshot.py,intake.py,downloads_receipt.py,panel_evidence.py,bootstrap_evidence.py} "$stage/input/"
cp "$held/runtime/f58_readiness_driver.review.py" "$stage/input/bootstrap.py"
cp "$held/runtime/f58_readiness_checkpoint.review.py" "$stage/input/f58_packaged_track_checkpoint.py"
cp "$held/runtime/f58_readiness_track_info.review.py" "$stage/input/track-info.py"
cp "$held/runtime/f58_ownership_repair_capture.review.py" "$stage/input/exact_b_xwayland_owned_capture.py"
mkdir "$stage/input/track-seed"
cp "$held/seed/mcp-expectations.json" "$stage/input/track-seed/"
cp "$(dirname -- "$payload")/pins.json" "$stage/input/package-pins.json"
ocr_data="$(dpkg-query -L tesseract-ocr-eng | awk '/\/eng\.traineddata$/ {print}')"
[[ "$ocr_data" == /usr/share/tesseract-ocr/*/eng.traineddata && "$ocr_data" != *$'\n'* ]]
sha256sum -- /usr/bin/tesseract "$ocr_data" > "$stage/input/ocr.sha256"
printf 'exact\n' > "$stage/input/mode"
printf 'normal\n' > "$stage/input/fixture-startup"
touch "$stage/input/route-preselected"
git -C "$product_dir" show HEAD:scripts/release/smoke-installed.py |
  sed 's/ channels=2 norewinds=1"/ channels=2"/' > "$stage/input/scripts/release/smoke.py"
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
if [[ "$panel" == 1 ]]; then
  sed 's|<type>session</type>|<type>accessibility</type>|; s|/run/private/session-bus|/run/private/track-atspi|'     "$stage/input/bus.conf" > "$stage/input/atspi.conf"
fi
cat > "$stage/input/run.py" <<'PY'
import importlib.util
import json
import os
import re
import socket
from pathlib import Path
import subprocess
import time

def record_phase(label):
    pending = Path("/state/failure-phase.pending")
    pending.write_text(label + "\n", encoding="ascii")
    pending.replace("/state/failure-phase")


record_phase("runtime-bootstrap")
unit = os.environ["BURRATA_PRIVATE_UNIT"]
if not re.fullmatch(r"burrata-private-track-b-[0-9a-f-]{36}\.service", unit):
    raise SystemExit(1)
with Path("/state/runtime/unit-entered").open("x", encoding="ascii") as marker:
    os.fchmod(marker.fileno(), 0o600)
    marker.write(unit + "\n")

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
record_phase("audio")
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
    record_phase("weston")
    owned.append(smoke.start_headless_weston(env, temp))
    display = runtime / env["WAYLAND_DISPLAY"]
    assert display.is_socket()
    record_phase("private-xwayland")
    import sys
    sys.path.insert(0, "/input")
    from exact_b_escape_actor import start_xwayland
    start_xwayland(env, owned)
    record_phase("session-bus")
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
        record_phase("private-atspi")
        a11y = Path("/run/private/track-atspi")
        env["AT_SPI_BUS_ADDRESS"] = f"unix:path={a11y}"
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
        for command, condition in (
            (["/usr/bin/dbus-daemon", "--nofork", "--config-file=/input/atspi.conf"], a11y.is_socket),
            ([os.environ["TRACK_INFO_REGISTRY"]], None),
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
    mode = Path("/input/mode").read_text().strip()
    route_file = Path("/input/private-alsa.py")
    if route_file.is_file():
        record_phase("private-alsa-route")
        route_ns = {}
        exec(compile(route_file.read_bytes(), str(route_file), "exec"), route_ns)
        env = route_ns["route"](env, fixture=mode == "fixture")
    record_phase("private-app-bootstrap")
    namespace = {}
    from bootstrap_evidence import marker as bootstrap_marker
    bootstrap_marker(Path("/state/runtime/bootstrap-gate"), unit, ("driver-load",))
    exec(compile(Path("/input/bootstrap.py").read_bytes(), "/input/bootstrap.py", "exec"), namespace)
    evidence = namespace["bootstrap"](env)
    if route_file.is_file():
        evidence["privateAlsaConfigured"] = True
        if mode == "fixture":
            evidence["privateAlsaRouteAndForbiddenOutputsVerified"] = True
except Exception:
    raise SystemExit(1) from None
finally:
    failures = []
    for child in reversed(owned):
        try:
            smoke.stop_process(child, temp)
        except Exception:
            failures.append(True)
    if failures or any(child.poll() is None for child in owned):
        record_phase("owned-teardown")
        raise SystemExit(1) from None
for socket in (pulse, display, bus, Path("/run/private/track-atspi"), Path("/tmp/.X11-unix/X93")):
    if socket.exists():
        record_phase("owned-teardown")
        raise SystemExit(1)
print(json.dumps({"passed": True, "onePrivateSinkAndMonitor": True,
                  "waylandClientConnected": True, "privateBusNoExternalActivation": True,
                  "allOwnedServicesReaped": True, "privateSocketsRemoved": True,
                  "loopbackOnly": True, **evidence}))
PY
check_resources
trap stage_interrupt INT TERM
stage_deletable=0
set +e
/usr/bin/timeout -k 5 155 /usr/bin/systemd-run --user --wait --pipe --quiet --collect --unit="$unit" \
  --property=KillMode=control-group --property=MemoryMax=2500M --property=MemoryHigh=1988M \
  --property=MemorySwapMax=0 --property=RuntimeMaxSec="$runtime_max" --property=TimeoutStopSec=15 \
  /usr/bin/bwrap --unshare-all --die-with-parent --new-session --clearenv \
  --ro-bind /usr /usr --symlink usr/bin /bin --ro-bind /lib /lib --ro-bind /lib64 /lib64 \
  --proc /proc --dev /dev --dir /run --dir /etc \
  --ro-bind "$stage/input/passwd" /etc/passwd --ro-bind "$stage/input/group" /etc/group \
  --bind "$stage/state" /state --bind "$stage/state/runtime" /run/private --bind "$stage/state/tmp" /tmp \
  --ro-bind "$stage/input" /input \
  --ro-bind "$payload" /pkg --ro-bind "$stage/fixture" /fixture \
  --chdir /state --setenv BURRATA_PRIVATE_UNIT "$unit" --setenv TRACK_INFO_REGISTRY "$registry" --setenv PATH /usr/bin:/bin --setenv LANG C.UTF-8 \
  --setenv HOME /state/home --setenv XDG_DATA_HOME /state/data --setenv XDG_CONFIG_HOME /state/config \
  --setenv XDG_CACHE_HOME /state/cache --setenv XDG_STATE_HOME /state/state \
  --setenv XDG_RUNTIME_DIR /run/private --setenv TMPDIR /state/tmp \
  -- /usr/bin/python3 -I -B /input/run.py >"$stage/state/receipt" 2>/dev/null
result=$?
set -e
/usr/bin/timeout -k 2 18 /usr/bin/systemctl --user stop "$unit" >/dev/null 2>&1 || true
if confirm_stage_collection; then
  failure_phase=unreported
  if [[ "$result" != 0 && -f "$stage/state/failure-phase" && ! -L "$stage/state/failure-phase" ]] &&
      [[ "$(stat -c %s -- "$stage/state/failure-phase")" -le 32 ]]; then
    candidate=
    IFS= read -r candidate <"$stage/state/failure-phase" || candidate=
    case "$candidate" in
      runtime-bootstrap|audio|weston|private-xwayland|session-bus|private-atspi|private-alsa-route|private-app-bootstrap|owned-teardown|track-info-ax-bind|track-info-x-window|track-info-private-focus|track-info-b-activated|track-info-b-root|track-info-b-panel|track-info-b-projection|track-info-b-stale|track-info-b-file|track-info-b-queue|track-info-b-ready|track-info-b-post-focus|track-info-selection|track-info-title|track-info-pre-dispatch|track-info-escape)
        if [[ "$(stat -c %s -- "$stage/state/failure-phase")" -eq $(("${#candidate}" + 1)) ]]; then
          failure_phase="$candidate"
        fi ;;
    esac
  fi
  report=
  if [[ "$result" == 0 && -f "$stage/state/receipt" && ! -L "$stage/state/receipt" ]] &&
      size="$(stat -c %s -- "$stage/state/receipt")" && [[ "$size" -le 4096 ]]; then
    report="$(cat -- "$stage/state/receipt")"
  fi
  stopped_state="$(/usr/bin/python3 -I -B "$held/stopped.py" "$stage" "$unit")"
  report_failure() {
    local panel bootstrap
    panel="$(/usr/bin/python3 -I -B "$held/panel_evidence.py" "$stage/state/runtime/panel-evidence" "$unit")"
    bootstrap="$(/usr/bin/python3 -I -B "$held/bootstrap_evidence.py" "$stage/state/runtime" "$unit")"
    printf '{"passed":false,"lastPhase":"%s","ownedUnitCollected":true,"ownedStageRemoved":false,"stoppedState":"%s","panelEvidence":%s,"bootstrapEvidence":%s}\n' "$1" "$stopped_state" "$panel" "$bootstrap"
    exit 1
  }
  if [[ "$result" != 0 ]]; then
    report_failure "$failure_phase"
  fi
  if [[ -z "$report" ]]; then
    report_failure receipt-validation
  fi
  if ! validated="$(printf '%s\n' "$report" | /usr/bin/python3 -I -B "$held/runtime/finalize_exact_b_escape.py" 2>/dev/null)"; then
    report_failure receipt-validation
  fi
  [[ "$stopped_state" == unchanged ]] || report_failure stopped-db
  cleanup_stage
  test ! -e "$stage"
  trap - EXIT
  printf '%s,"stoppedState":"unchanged"}\n' "${validated%\}}"
  exit 0
fi
exit 1
