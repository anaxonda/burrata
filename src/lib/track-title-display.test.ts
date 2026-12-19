import { expect, it } from "vitest";
import { readableTitle } from "./track-title-display";
it("hides id-like titles", () => {
  expect(readableTitle("933df84ec41a4b3e8c0d1f2a3b4c5d6e")).toBe("Unknown title");
  expect(readableTitle("  ")).toBe("Unknown title");
  expect(readableTitle("Abbey Road")).toBe("Abbey Road");
  expect(readableTitle("Deadbeef")).toBe("Deadbeef");
});
