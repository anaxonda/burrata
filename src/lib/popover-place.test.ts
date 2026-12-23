import { describe, expect, it } from "vitest";
import { placePopover } from "./popover-place";

const view = { width: 1140, bottom: 464 };
const overlaps = (anchor: { top: number; bottom: number }, at: { top: number; maxHeight: number }, height: number) =>
  at.top < anchor.bottom && at.top + Math.min(height, at.maxHeight) > anchor.top;

describe("floating menu placement", () => {
  it("opens below the trigger and shrinks to the space above the player bar", () => {
    const anchor = { top: 100, bottom: 144, right: 1100 };
    const at = placePopover(anchor, { width: 352, height: 700 }, view);
    expect(at.top).toBe(152);
    expect(at.top + at.maxHeight).toBeLessThanOrEqual(view.bottom - 8);
    expect(overlaps(anchor, at, 700)).toBe(false);
  });

  it("opens above when that side has the room, still clear of the trigger", () => {
    const anchor = { top: 380, bottom: 424, right: 1100 };
    const at = placePopover(anchor, { width: 352, height: 300 }, view);
    expect(at.top + 300).toBe(anchor.top - 8);
    expect(overlaps(anchor, at, 300)).toBe(false);
  });

  it("never covers the trigger, whatever the height", () => {
    for (const top of [8, 90, 200, 300, 400]) for (const height of [40, 200, 512, 900]) {
      const anchor = { top, bottom: top + 44, right: 60 };
      const at = placePopover(anchor, { width: 352, height }, view);
      expect(overlaps(anchor, at, height), `${top}/${height}`).toBe(false);
      expect(at.left).toBe(8);
    }
  });
});
