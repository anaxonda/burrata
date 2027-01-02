// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { takeReopenState, watchClosedWindow } from "./closed-window";
import type { PageUse } from "./page-unload";

const free: PageUse = { nativePlayback: true, recordingLoaded: true, autoplayRadio: false, radioStation: false,
  trackDetection: false, otherTabs: false, dialogOpen: false, unsavedText: false, pageWork: false };
afterEach(() => { vi.useRealTimers(); localStorage.clear(); });

it("keeps reporting while needed, then hands over what survives the page", async () => {
  vi.useFakeTimers();
  const events = new Map<string, () => void>();
  const use = { ...free, dialogOpen: true };
  const report = vi.fn(async (_report: unknown) => {});
  const saved = vi.fn();
  window.addEventListener("pagehide", saved);
  const stop = watchClosedWindow({
    use: () => use, pagePlaying: () => false, remember: () => ({ view: "library" }),
    checkpoint: () => ({ frontendPreferences: { a: 1 }, webviewPlayback: {} }),
    listen: async (event, handler) => { events.set(event, handler); return () => events.delete(event); },
    report,
  });
  await Promise.resolve();
  events.get("window-closed")!();
  expect(report).toHaveBeenLastCalledWith({ playing: false, needed: true, working: false, checkpoint: null });
  expect(saved).not.toHaveBeenCalled();
  use.dialogOpen = false;
  vi.advanceTimersByTime(5000);
  expect(report).toHaveBeenLastCalledWith({ playing: false, needed: false, working: false, checkpoint: { frontendPreferences: { a: 1 }, webviewPlayback: {} } });
  expect(saved).toHaveBeenCalled();
  expect(takeReopenState()).toEqual({ view: "library" });
  expect(takeReopenState()).toBeNull();
  events.get("window-reopened")!();
  expect(vi.getTimerCount()).toBe(0);
  stop();
  window.removeEventListener("pagehide", saved);
});
