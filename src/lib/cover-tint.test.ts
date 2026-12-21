import { describe, expect, it } from "vitest";
import { paletteFromPixels, contrastRatio } from "./cover-palette";
import { coverTint, coverTintActive, crossfadeMidpointContrast, coverTintKey, loadCoverTintMode, parseCoverTintMode } from "./cover-tint";

const solid = (r: number, g: number, b: number) => Array.from({ length: 24 * 24 }, () => [r, g, b, 255]).flat();
const hex = (h: string): [number, number, number] => [1, 3, 5].map(i => parseInt(h.slice(i, i + 2), 16)) as [number, number, number];
const luma = (h: string) => contrastRatio(hex(h), [0, 0, 0]);

describe("cover tint contrast guard", () => {
  const covers: Record<string, number[]> = { red: solid(200, 30, 40), neon: solid(0, 255, 60), yellow: solid(250, 235, 40), blue: solid(20, 40, 200) };
  for (const [name, px] of Object.entries(covers)) for (const theme of ["dark", "light"] as const) {
    it(`${name} ${theme}: accent passes 4.5:1 on the glass and the ink passes on the accent`, () => {
      const t = coverTint(paletteFromPixels(px), theme);
      expect(t).not.toBeNull();
      const [r, g, b] = (t!.glass.match(/\d+/g) ?? []).slice(0, 3).map(Number);
      expect(contrastRatio(hex(t!.accent), [r!, g!, b!])).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(hex(t!.accentInk), hex(t!.accent))).toBeGreaterThanOrEqual(4.5);
    });
  }
  it("a yellow cover on the light theme gets an amber accent, not a muddy olive", () => {
    const t = coverTint(paletteFromPixels(solid(250, 235, 40)), "light")!;
    const [r, g, b] = hex(t.accent);
    expect(r).toBeGreaterThan(g); // amber/orange, not olive (where green ~ red)
    expect(g).toBeGreaterThan(b);
    expect(r - g).toBeGreaterThan(40);
  });
  it("grey covers fall back to the theme (null)", () => {
    expect(coverTint(paletteFromPixels(solid(120, 120, 120)), "dark")).toBeNull();
    expect(coverTint(paletteFromPixels(solid(120, 120, 120)), "light")).toBeNull();
    expect(coverTint(paletteFromPixels([]), "dark")).toBeNull();
  });
  it("an unreachable contrast falls back instead of shipping a weak accent", () => {
    expect(coverTint({ accent: "#222222", accentLight: "#eeeeee", deep: "#101010" }, "dark")).toBeNull();
    expect(luma("#ffffff")).toBeGreaterThan(1);
  });
});

describe("cover tint setting", () => {
  it("defaults to full screen, parses and persists", () => {
    expect(parseCoverTintMode(null)).toBe("fullscreen"); expect(parseCoverTintMode("junk")).toBe("fullscreen");
    expect(parseCoverTintMode("everywhere")).toBe("everywhere"); expect(parseCoverTintMode("off")).toBe("off");
    const store = new Map([[coverTintKey, "everywhere"]]);
    expect(loadCoverTintMode({ getItem: k => store.get(k) ?? null })).toBe("everywhere");
  });
  it("applies by mode", () => {
    expect(coverTintActive("fullscreen", true)).toBe(true); expect(coverTintActive("fullscreen", false)).toBe(false);
    expect(coverTintActive("everywhere", false)).toBe(true); expect(coverTintActive("off", true)).toBe(false);
  });
  it("accounts for the translucent glass over the artwork and for the cross-fade midpoint", () => {
    // Dark glass over a pale cover: the accent clears 4.5:1 on the composited surface, not just the opaque one.
    const palette = { accent: "#e8e0a0", accentLight: "#c8a000", deep: "#f4f0c0" };
    const t = coverTint(palette, "dark");
    expect(t).not.toBeNull();
    const [r, g, b] = (t!.glass.match(/\d+/g) ?? []).slice(0, 3).map(Number);
    const over = [r!, g!, b!].map((v, i) => Math.round(v * 0.66 + hex(palette.deep)[i]! * 0.34)) as [number, number, number];
    expect(contrastRatio(hex(t!.accent), over)).toBeGreaterThanOrEqual(4.5);
    const red = coverTint(paletteFromPixels(solid(200, 30, 40)), "dark")!, neon = coverTint(paletteFromPixels(solid(0, 255, 60)), "dark")!;
    expect(crossfadeMidpointContrast(red, red)).toBeGreaterThanOrEqual(4.5);
    expect(crossfadeMidpointContrast(red, neon)).toBeGreaterThan(1);
  });
  it("the cross-fade midpoint includes the glass alpha over the underlying artwork", () => {
    const tint = { accent: "#808080", accentInk: "#000000", glass: "rgb(10 10 10 / 0.66)", raised: "rgb(255 255 255 / 0.08)" };
    // Against the opaque glass alone this passes 4.5:1; over white artwork the translucent glass lets the cover through.
    expect(crossfadeMidpointContrast(tint, tint)).toBeGreaterThanOrEqual(4.5);
    expect(crossfadeMidpointContrast({ ...tint, under: ["#ffffff"] }, { ...tint, under: ["#ffffff"] })).toBeLessThan(4.5);
  });
});
