import { describe, expect, it } from "vitest";
import { HUE_PAIRS, coverKey, coverTextContrast, generatedCover, hash32, wrapClamp } from "./generated-cover";

describe("generated cover", () => {
  it("gives the same artist the same colours regardless of title or case", () => {
    const a = generatedCover({ artist: "Boards of Canada", title: "Roygbiv" });
    const b = generatedCover({ artist: "  boards of  canada ", title: "Dayvan Cowboy", album: "Other" });
    expect(a.stops).toEqual(b.stops);
    expect(a.palette).toEqual(b.palette);
    expect(a.dataUrl).not.toEqual(b.dataUrl);
    expect(generatedCover({ artist: "Boards of Canada", title: "Roygbiv" }).svg).toBe(a.svg);
  });
  it("falls back to album, then title, for the colour identity", () => {
    expect(coverKey({ album: "Selected Ambient Works", title: "x" })).toBe("selected ambient works");
    expect(coverKey({ title: "Only Title" })).toBe("only title");
    expect(coverKey({})).toBe("unknown");
  });
  it("spreads artists over the curated palettes", () => {
    const used = new Set(Array.from({ length: 200 }, (_, i) => hash32(`artist ${i}`) % HUE_PAIRS.length));
    expect(used.size).toBe(HUE_PAIRS.length);
  });
  it("keeps AA text contrast in both themes for every curated pair", () => {
    for (let i = 0; i < 300; i++) for (const light of [false, true]) {
      const cover = generatedCover({ artist: `Artist ${i}`, title: "T" }, { light });
      expect(coverTextContrast(cover)).toBeGreaterThanOrEqual(7);
    }
  });
  it("clamps long text to two lines without cutting words mid-line or overflowing", () => {
    const lines = wrapClamp("A very long track title that keeps going and going well past the end of the cover", 58, 496, 2);
    expect(lines).toHaveLength(2);
    expect(lines[1]!.endsWith("…")).toBe(true);
    expect(wrapClamp("Short", 58, 496, 2)).toEqual(["Short"]);
    const long = wrapClamp("Pneumonoultramicroscopicsilicovolcanoconiosis".repeat(3), 46, 496, 2);
    expect(long).toHaveLength(2);
  });
  it("escapes markup in titles and produces a self-contained SVG", () => {
    const cover = generatedCover({ artist: "AC/DC <b>", title: "Rock & Roll \"Ain't\"" });
    expect(cover.svg).not.toContain("<b>");
    expect(cover.svg).toContain("&amp;");
    expect(cover.dataUrl.startsWith("data:image/svg+xml")).toBe(true);
    expect(cover.svg).not.toMatch(/https?:\/\/(?!www\.w3\.org)/);
  });
  it("draws only the gradient when text is off (Now Playing shows title and artist itself)", () => {
    const plain = generatedCover({ artist: "Aurora Vale", title: "Night Drive" }, { text: false });
    expect(plain.svg).not.toContain("<text"); expect(plain.titleLines).toEqual([]);
    expect(generatedCover({ artist: "Aurora Vale", title: "Night Drive" }).svg).toContain("<text");
  });

  it("centres text for the record label variant", () => {
    expect(generatedCover({ artist: "A", title: "B" }, { label: true }).svg).toContain('text-anchor="middle"');
  });
  it("renders a title-less track from the artist alone", () => {
    expect(generatedCover({ artist: "Solo" }).titleLines).toEqual([]);
  });
});
