"""Keep AT-SPI reads fresh on both single-node and Jammy clients."""
import os


def require_fresh_reads(accessible):
    if not callable(getattr(accessible, "clear_cache_single", None)) and os.environ.get("ATSPI_NO_CACHE") != "1":
        raise RuntimeError("atspi-cache-policy")


def refresh(accessible):
    clear = getattr(accessible, "clear_cache_single", None)
    if callable(clear):
        clear()
    else:
        require_fresh_reads(accessible)
