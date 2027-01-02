// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { SECTION_COLORS_KEY, hasSectionColors, loadSectionColors, saveSectionColors } from "./section-colors";

beforeEach(() => localStorage.clear());

describe("section colours", () => {
  it("is Line until chosen, and stores only another choice", () => {
    expect(loadSectionColors()).toBe("line");
    saveSectionColors("filled");
    expect(loadSectionColors()).toBe("filled");
    saveSectionColors("line");
    expect(localStorage.getItem(SECTION_COLORS_KEY)).toBeNull();
  });
  it("is offered only by themes that have section colours", () => {
    expect([undefined, "okabe-ito"].map(hasSectionColors)).toEqual([true, true]);
    expect(["rave", "rave-dark", "monochrome", "monochrome-dark"].map(hasSectionColors)).toEqual([false, false, false, false]);
  });
});
