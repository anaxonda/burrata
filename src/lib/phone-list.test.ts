import { describe, expect, it } from "vitest";
import { longDuration, playlistSecondary, radioSecondary, groupByLetter, scrubberLetterAt, sectionLetter, showLetterIndex } from "./phone-list";

describe("phone list helpers", () => {
  it("derives section letters", () => {
    expect(sectionLetter("Bon Iver")).toBe("B");
    expect(sectionLetter("The National")).toBe("N");
    expect(sectionLetter("Édith Piaf")).toBe("E");
    expect(sectionLetter("2Pac")).toBe("#");
    expect(sectionLetter("")).toBe("#");
  });
  it("groups consecutive names into letter sections", () => {
    const sections = groupByLetter(["Abba", "Air", "Beck", "The Band", "Zed"], name => name);
    expect(sections.map(s => [s.letter, s.items.length])).toEqual([["A", 2], ["B", 2], ["Z", 1]]);
  });
  it("maps scrubber positions to letters and clamps", () => {
    const letters = ["A", "B", "C", "D"];
    expect(scrubberLetterAt(letters, 0)).toBe("A");
    expect(scrubberLetterAt(letters, 0.3)).toBe("B");
    expect(scrubberLetterAt(letters, 0.99)).toBe("D");
    expect(scrubberLetterAt(letters, 1)).toBe("D");
    expect(scrubberLetterAt(letters, -4)).toBe("A");
    expect(scrubberLetterAt([], 0.5)).toBeUndefined();
  });
  it("shows the index only for long, name-sorted phone lists", () => {
    expect(showLetterIndex(40, "name", "list", true)).toBe(true);
    expect(showLetterIndex(10, "name", "list", true)).toBe(false);
    expect(showLetterIndex(40, "releaseDate", "list", true)).toBe(false);
    expect(showLetterIndex(40, "name", "grid", true)).toBe(false);
    expect(showLetterIndex(40, "name", "list", false)).toBe(false);
  });
});

describe("list/grid preference persistence", () => {
  it("remembers the layout per list on this device", async () => {
    const { saveLibraryEntityLayouts, readLibraryEntityLayouts } = await import("./library");
    const store = new Map<string, string>();
    const original = globalThis.localStorage;
    Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) } });
    try {
      expect(readLibraryEntityLayouts()).toEqual({ artistLayout: "grid", albumLayout: "grid" });
      saveLibraryEntityLayouts({ artistLayout: "list", albumLayout: "grid" });
      expect(readLibraryEntityLayouts()).toEqual({ artistLayout: "list", albumLayout: "grid" });
    } finally { Object.defineProperty(globalThis, "localStorage", { configurable: true, value: original }); }
  });
});

describe("phone row secondary lines", () => {
  it("formats playlists and radio", () => {
    expect(playlistSecondary(34, 7800)).toBe("34 tracks · 2 h 10 min");
    expect(playlistSecondary(1)).toBe("1 track");
    expect(longDuration(2700)).toBe("45 min");
    expect(longDuration(7200)).toBe("2 h");
    expect(radioSecondary({ tags: "jazz,smooth", country: "France" })).toBe("jazz · France");
    expect(radioSecondary({})).toBe("");
  });
});
