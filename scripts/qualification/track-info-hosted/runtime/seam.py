"""Held replacement for the post-focus observe_and_close seam, with fake dependencies."""
from dataclasses import dataclass
from time import monotonic

from observer import Gate, ProbeError, Result, closure_verified, observe, readiness_failure

SOURCE = "f58bf0bb8b16873a454aa0bb55eff043695fa513"


@dataclass(frozen=True)
class Frame:
    window_key: tuple
    panel_key: tuple
    captured_at: float
    title_exact: bool
    stale_a: bool
    crop_key: tuple


class HeldCloseSequence:
    def __init__(self, adapter, baseline, window_key, row_key, *, clock=monotonic):
        self.adapter = adapter
        self.baseline = baseline
        self.window_key = window_key
        self.row_key = row_key
        self.clock = clock
        self.spent = False

    def run(self):
        if self.spent:
            return {"outcome": "spent", "panelBTitleShowing": False, "panelClosed": False}
        self.spent = True
        title = False
        first = None

        def result(outcome, closed=False):
            return {"outcome": outcome, "panelBTitleShowing": title, "panelClosed": closed,
                    "axTitle": first.title.value if first is not None else "unavailable",
                    "axClose": first.close.value if first is not None else "unavailable"}

        def window_ok(limit):
            return (self.clock() < limit
                    and self.adapter.window_matches(self.window_key, limit) is True
                    and self.clock() < limit)

        try:
            limit = self.clock() + 5
            if not window_ok(limit):
                return result("window-unverified")
            first = observe(self.adapter, self.baseline, clock=self.clock, limit=limit)
            failure = readiness_failure(first, self.row_key)
            if failure is not None:
                return result(failure.value)
            frame = self.adapter.read_frame(self.window_key, first.panel_key, min(limit, self.clock() + 3))
            if (frame.window_key != self.window_key or frame.panel_key != first.panel_key
                    or not frame.title_exact or frame.stale_a
                    or not 0 <= self.clock() - frame.captured_at <= 3):
                return result("title-unverified")
            title = True
            fresh = observe(self.adapter, self.baseline, clock=self.clock, limit=limit)
            failure = readiness_failure(fresh, self.row_key)
            if failure is not None:
                return result(failure.value)
            if fresh.panel_key != first.panel_key:
                return result("rebind-unverified")
            if (not window_ok(limit)
                    or self.adapter.panel_crop(first.panel_key, limit) != frame.crop_key
                    or not window_ok(limit) or not 0 <= self.clock() - frame.captured_at <= 3):
                return result("window-unverified")
            if self.adapter.final_ownership(self.window_key, fresh.panel_key, self.row_key, limit) is not True:
                return result(Gate.FINAL_OWNER.value)
            if self.adapter.simulate_close(self.window_key, self.row_key) is not True:
                return result("close-uncertain")
            limit = self.clock() + 2
            previous = None
            for _ in range(8):
                if not window_ok(limit):
                    return result("close-window-unverified")
                observed = observe(self.adapter, self.baseline, clock=self.clock, limit=limit)
                if not window_ok(limit):
                    return result("close-window-unverified")
                if observed.row is not Result.FOCUSED or observed.row_key != self.row_key:
                    return result("close-row-unverified")
                if observed.modal_showing is None or not observed.queue_unchanged:
                    return result("close-state-unverified")
                if previous is not None and closure_verified(previous, observed):
                    return result("passed", closed=True)
                previous = observed
                self.adapter.sample_pause(limit)
            return result("close-unconfirmed")
        except ProbeError as error:
            return result(error.gate.value)
        except OSError:
            return result("observer-unavailable")
