import { describe, expect, it } from "vitest";
import { cometAlpha, ringPoint, COMET_TAIL_DEG } from "./beat-ring-geometry";
describe("ring geometry", () => {
  it("hits the edges of a square at the cardinal angles", () => {
    expect(ringPoint(0, 100, 100, 16, false).y).toBeCloseTo(-100);
    expect(ringPoint(90, 100, 100, 16, false).x).toBeCloseTo(100);
    expect(ringPoint(180, 100, 100, 16, false).y).toBeCloseTo(100);
  });
  it("rounds the corners: diagonal point is inside the sharp corner and on the corner circle", () => {
    const p = ringPoint(45, 100, 100, 20, false);
    expect(Math.hypot(p.x - 80, p.y + 80)).toBeCloseTo(20);
    expect(p.x).toBeLessThan(100);
  });
  it("circle uses the shorter half size", () => { const p = ringPoint(90, 120, 100, 0, true); expect(p.x).toBeCloseTo(100); });
  it("comet fades at both ends and peaks near the head", () => {
    expect(cometAlpha(0)).toBe(0); expect(cometAlpha(COMET_TAIL_DEG)).toBe(0);
    expect(cometAlpha(3)).toBeCloseTo(1); expect(cometAlpha(40)).toBeGreaterThan(cometAlpha(70));
  });
});
