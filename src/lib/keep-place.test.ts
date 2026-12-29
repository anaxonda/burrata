import { describe, expect, it } from "vitest";
import { movedRows } from "./keep-place";

describe("movedRows", () => {
  it("follows the first visible row past added and removed rows", () => {
    expect(movedRows(["a", "b", "c"], ["x", "a", "b", "c"], 1)).toBe(1);
    expect(movedRows(["a", "b", "c"], ["b", "c"], 1)).toBe(-1);
    expect(movedRows(["a", "b", "c"], ["a", "b", "c", "x"], 1)).toBe(0);
  });
  it("takes the next row when the visible one was removed", () => {
    expect(movedRows(["a", "b", "c"], ["x", "y", "a", "c"], 1)).toBe(1);
    expect(movedRows(["a", "b"], [], 1)).toBe(0);
  });
});
