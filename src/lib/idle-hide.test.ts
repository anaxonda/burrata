import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createIdleHide, parseHideControls } from "./idle-hide";

describe("artwork view idle hide", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());
  it("hides after 3 s idle and reveals on activity", () => {
    const changes: boolean[] = [];
    const idle = createIdleHide({ blocked: () => false, onChange: v => changes.push(v) });
    vi.advanceTimersByTime(2999); expect(changes).toEqual([]);
    vi.advanceTimersByTime(1); expect(changes).toEqual([true]);
    idle.poke(); expect(changes).toEqual([true, false]);
    vi.advanceTimersByTime(3000); expect(changes).toEqual([true, false, true]);
    idle.stop(); expect(changes[changes.length - 1]).toBe(false);
  });
  it("activity restarts the countdown", () => {
    const changes: boolean[] = [];
    const idle = createIdleHide({ blocked: () => false, onChange: v => changes.push(v) });
    vi.advanceTimersByTime(2000); idle.poke(); vi.advanceTimersByTime(2000);
    expect(changes).toEqual([]);
    vi.advanceTimersByTime(1000); expect(changes).toEqual([true]);
    idle.stop();
  });
  it("never hides while blocked (menu, drag, seek, input, paused) and hides once unblocked", () => {
    let blocked = true; const changes: boolean[] = [];
    const idle = createIdleHide({ blocked: () => blocked, onChange: v => changes.push(v) });
    vi.advanceTimersByTime(9000); expect(changes).toEqual([]);
    blocked = false; vi.advanceTimersByTime(3000); expect(changes).toEqual([true]);
    idle.stop();
  });
  it("defaults to on", () => { expect(parseHideControls(null)).toBe(true); expect(parseHideControls("0")).toBe(false); });
});

it("hides at once on request, even where it would not hide by itself, and the next activity reveals", () => {
  vi.useFakeTimers();
  const onChange = vi.fn();
  const idle = createIdleHide({ delayMs: 100, blocked: () => true, onChange });
  idle.hide();
  expect(onChange).toHaveBeenLastCalledWith(true);
  vi.advanceTimersByTime(500);
  idle.poke();
  expect(onChange).toHaveBeenLastCalledWith(false);
  idle.stop();
  vi.useRealTimers();
});
