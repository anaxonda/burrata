import { describe, expect, it } from "vitest";
import { clampShareIndicatorCenter as clamp, SHARE_INDICATOR_EDGE_PAD as PAD } from "./share-indicator-layout";

describe("clampShareIndicatorCenter", () => {
  it("leaves a centre that already fits alone", () => {
    expect(clamp(80, 28, 165)).toBe(80);
  });
  it("keeps the marker's top edge below the progress line", () => {
    const centre = clamp(10, 40, 165);
    expect(centre - 20).toBeGreaterThanOrEqual(PAD);
  });
  it("keeps the bottom edge inside the bar", () => {
    const centre = clamp(300, 40, 165);
    expect(centre + 20).toBeLessThanOrEqual(165 - PAD);
  });
  it("caps an oversized marker at 40 px instead of letting it fill the bar", () => {
    const centre = clamp(0, 130, 165);
    expect(centre - 20).toBeGreaterThanOrEqual(PAD);
  });
  it("centres in a bar too short for marker plus padding", () => {
    expect(clamp(5, 40, 50)).toBe(25);
  });
});
