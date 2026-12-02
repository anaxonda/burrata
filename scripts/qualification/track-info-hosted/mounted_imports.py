"""Import the actual staged Python chain without starting a service or display."""
import ctypes
import importlib
from pathlib import Path
import runpy
import socket
import sys

sys.path.insert(0, "/input")
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
from PIL import Image

assert sys.version_info >= (3, 10)
assert all(not Path(path).exists() for path in ("/home", "/run/user", "/dev/input"))
assert {name for _, name in socket.if_nameindex()} == {"lo"}
for library, symbol in (("libX11.so.6", "XQueryTree"), ("libxcb.so.1", "xcb_connect"),
                        ("libxcb-res.so.0", "xcb_res_query_client_ids")):
    assert hasattr(ctypes.CDLL(library), symbol)
assert all(callable(method) for method in (
    Atspi.Accessible.get_child_count, Atspi.Accessible.get_child_at_index,
    Atspi.Accessible.clear_cache_single, Atspi.Accessible.get_attributes,
    Atspi.Text.get_text, Atspi.StateSet.contains))
for name in ("exact_b_escape_actor", "f58_private_focus_worker", "track_b_observe_actor",
             "exact_b_xwayland_observers", "exact_b_xwayland_owned_capture",
             "observer", "seam", "gate_record", "stopped", "bootstrap_evidence", "panel_evidence"):
    importlib.import_module(name)
driver = runpy.run_path("/input/bootstrap.py")
assert all(driver[name] is not None for name in ("track_info", "track_mcp", "track_route", "startup_phases"))
assert callable(driver["bootstrap"])
assert callable(runpy.run_path("/input/scripts/release/smoke.py")["start_headless_weston"])
assert Image.new("RGB", (1, 1)).size == (1, 1)
