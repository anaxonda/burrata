import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { asksForPlayer, createReveal, cycleZoom, DEFAULT_GRID_ZOOM, gridBarKey, legacyStripKey, migrateGridBar, nearBottomEdge, parseBoolSetting, parseGridZoom, scrubTime, snapToBeat, stepZoom, toggleWhole, wholeTrackLines, wholeTrackTime, windowSeconds } from "./beat-grid-seek";
import { parseBeatGrid } from "./beat-source";

const grid = parseBeatGrid({ bpmAnalysis: { bpm: 120, confidence: 0.9, beatGrid: { firstBeatMs: 500, beatsPerBar: 4, downbeatOffsetMs: 500, sections: [{ startMs: 500, bpm: 120 }] } } })!;

describe("zoom", () => {
  it("steps through 8 / 12 / 16 / whole and clamps", () => {
    expect(stepZoom(12, 1)).toBe(16); expect(stepZoom(16, 1)).toBe("whole"); expect(stepZoom("whole", 1)).toBe("whole");
    expect(stepZoom(12, -1)).toBe(8); expect(stepZoom(8, -1)).toBe(8);
  });
  it("double tap toggles whole and the last zoom", () => {
    expect(toggleWhole(16, 16)).toBe("whole"); expect(toggleWhole("whole", 8)).toBe(8); expect(toggleWhole("whole", "whole")).toBe(DEFAULT_GRID_ZOOM);
  });
  it("parses and sizes the window", () => {
    expect(parseGridZoom("whole")).toBe("whole"); expect(parseGridZoom("16")).toBe(16); expect(parseGridZoom("x")).toBe(12); expect(parseGridZoom(null)).toBe(12);
    expect(windowSeconds(12, 300)).toBe(12); expect(windowSeconds("whole", 300)).toBe(300);
  });
});

describe("scrub and snap", () => {
  it("dragging left moves later, clamped to the track", () => {
    expect(scrubTime(60, -100, 600, 12, 300)).toBeCloseTo(62, 6); // 100 px left of 600 px = 2 s of a 12 s window... drag right = earlier
    expect(scrubTime(60, 100, 600, 12, 300)).toBeCloseTo(58, 6);
    expect(scrubTime(1, 600, 600, 12, 300)).toBe(0); expect(scrubTime(299, -600, 600, 12, 300)).toBe(300);
    expect(scrubTime(5, 10, 0, 12, 300)).toBe(5);
  });
  it("whole-track click maps x to time", () => {
    expect(wholeTrackTime(300, 600, 240)).toBeCloseTo(120, 6); expect(wholeTrackTime(-5, 600, 240)).toBe(0); expect(wholeTrackTime(900, 600, 240)).toBe(240);
  });
  it("snaps to the nearest beat (120 BPM from 0.5 s) and leaves un-analysed tracks alone", () => {
    expect(snapToBeat(10.2, grid)).toBeCloseTo(10.0, 6); expect(snapToBeat(10.3, grid)).toBeCloseTo(10.5, 6);
    expect(snapToBeat(10.3, null)).toBe(10.3);
    expect(snapToBeat(0.1, grid, 100)).toBeCloseTo(0, 6);
  });
});

describe("whole-track lines", () => {
  it("shows bar lines only when 4 px apart, else phrase marks every 8 or 16 bars", () => {
    const wide = wholeTrackLines(grid, 60, 1200); // 2 s bars = 40 px
    expect(wide.kind).toBe("bar"); expect(wide.times[0]).toBeCloseTo(0.5, 6); expect(wide.times[1]).toBeCloseTo(2.5, 6);
    const dense = wholeTrackLines(grid, 300, 400); // 2.7 px per bar
    expect(dense.kind).toBe("phrase8"); expect(dense.times[1]! - dense.times[0]!).toBeCloseTo(16, 6);
    const dense2 = wholeTrackLines(grid, 1200, 600); // 1 px per bar -> 8 bars = 8px? 600/600 bars = 1px, 8 bars = 8 px
    expect(dense2.kind).toBe("phrase8");
    expect(wholeTrackLines(grid, 2000, 300).kind).toBe("phrase16"); expect(wholeTrackLines(grid, 6000, 300).kind).toBe("none");
    expect(wholeTrackLines(null, 100, 300).kind).toBe("none");
  });
});

describe("settings migration", () => {
  const store = (o: Record<string, string>) => (k: string) => o[k] ?? null;
  it("keeps an explicit new setting, otherwise turns the grid bar on when the old strip was on", () => {
    expect(migrateGridBar(store({ [gridBarKey]: "0", [legacyStripKey]: "strong" }))).toBe(false);
    expect(migrateGridBar(store({ [gridBarKey]: "1" }))).toBe(true);
    expect(migrateGridBar(store({ [legacyStripKey]: "subtle" }))).toBe(true);
    expect(migrateGridBar(store({ [legacyStripKey]: "off" }))).toBe(false);
    expect(migrateGridBar(store({}))).toBe(false);
  });
  it("parses booleans with a default", () => { expect(parseBoolSetting(null, true)).toBe(true); expect(parseBoolSetting("0", true)).toBe(false); expect(parseBoolSetting("1", false)).toBe(true); });
});

describe("reveal timer", () => {
  beforeEach(() => vi.useFakeTimers()); afterEach(() => vi.useRealTimers());
  it("reveals on poke, hides 3 s after the last poke, never while blocked", () => {
    let blocked = false; const changes: boolean[] = [];
    const r = createReveal({ blocked: () => blocked, onChange: v => changes.push(v) });
    vi.advanceTimersByTime(10_000); expect(changes).toEqual([]);
    r.poke(); expect(changes).toEqual([true]);
    vi.advanceTimersByTime(2000); r.poke(); vi.advanceTimersByTime(2000); expect(changes).toEqual([true]);
    blocked = true; vi.advanceTimersByTime(4000); expect(changes).toEqual([true]);
    blocked = false; vi.advanceTimersByTime(3100); expect(changes).toEqual([true, false]);
    r.poke(); r.hide(); expect(changes).toEqual([true, false, true, false]);
  });
  it("detects the bottom edge zone", () => { expect(nearBottomEdge(840, 900)).toBe(true); expect(nearBottomEdge(800, 900)).toBe(false); expect(nearBottomEdge(900, 900)).toBe(true); });
  it("leaves the player hidden while the mouse is on the grid's own times and zoom row", () => {
    expect(asksForPlayer(863, 900, true)).toBe(false); expect(asksForPlayer(863, 900, false)).toBe(true); expect(asksForPlayer(895, 900, true)).toBe(true);
  });
  it("zoom pill cycles 8, 12, 16, whole and back", () => {
    expect(cycleZoom(8)).toBe(12); expect(cycleZoom(16)).toBe("whole"); expect(cycleZoom("whole")).toBe(8);
  });
});

import { windowTrackTime } from "./beat-grid-seek";
describe("windowTrackTime", () => {
  it("maps a pointer in the scrolling window to track time around the now-line and clamps to the track", () => {
    expect(windowTrackTime(300, 600, 63, 12, 240)).toBe(63);
    expect(windowTrackTime(450, 600, 63, 12, 240)).toBeCloseTo(66);
    expect(windowTrackTime(0, 600, 2, 12, 240)).toBe(0);
    expect(windowTrackTime(600, 600, 239, 12, 240)).toBe(240);
    expect(windowTrackTime(10, 0, 63, 12, 240)).toBe(63);
  });
});
