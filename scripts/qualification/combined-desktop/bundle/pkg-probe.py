#!/usr/bin/python3 -I
"""Inert child on the representative payload bind."""
import os
from pathlib import Path
import subprocess
import time

if not os.environ.get("DISPLAY") or not os.environ.get("DBUS_SESSION_BUS_ADDRESS", "").startswith("unix:"):
    raise SystemExit(1)
subprocess.run(["/usr/bin/xdpyinfo"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
               timeout=2, check=True)
subprocess.run(["/usr/bin/dbus-send", "--session", "--dest=org.freedesktop.DBus", "--print-reply",
                "/org/freedesktop/DBus", "org.freedesktop.DBus.ListNames"],
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=2, check=True)
with Path("/state/wrapper-probe/ready").open("x") as gate:
    gate.write(str(os.getpid()) + "\n")
# Keep the authenticated wrapper chain alive until the explicit stop.
time.sleep(15)
