import ctypes as c
from exact_b_xwayland_boundary import Refused
import private_x_input_probe as x11

def replay_x_focus(owned):
    """Check server focus and held modifiers on the authenticated private display."""
    xlib = c.CDLL("libX11.so.6")
    native = x11.native
    ptr, word, num = c.c_void_p, c.c_ulong, c.c_int
    open_display = native(xlib, "XOpenDisplay", ptr, c.c_char_p)
    close_display = native(xlib, "XCloseDisplay", num, ptr)
    get_focus = native(xlib, "XGetInputFocus", num, ptr, c.POINTER(word), c.POINTER(num))
    query_pointer = native(xlib, "XQueryPointer", num, ptr, word, *([c.POINTER(word)] * 2),
                           *([c.POINTER(num)] * 4), c.POINTER(c.c_uint))
    display = open_display(x11.DISPLAY.encode())
    if not display:
        raise Refused("focus-unverified")
    try:
        focus, revert = word(), num()
        root, child = word(), word()
        geometry = [num() for _ in range(4)]
        mask = c.c_uint()
        get_focus(display, c.byref(focus), c.byref(revert))
        if not query_pointer(display, owned.root_xid, c.byref(root), c.byref(child),
                             *(c.byref(value) for value in geometry), c.byref(mask)):
            raise Refused("focus-unverified")
        return focus.value, mask.value
    finally:
        close_display(display)


STALE = ("aTitleName", "aTitleText", "oldCurrent", "oldHistorical", "oldUnverified",
         "previousSection", "warningName", "warningText")
