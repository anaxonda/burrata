import { describe, expect, it } from "vitest";
import { analyzeLogo, backdropWithContrast, logoContrast, LOGO_MIN_CONTRAST } from "./logo-display";

type Fill = (x: number, y: number) => [number, number, number, number];
function sample(width: number, height: number, naturalWidth: number, naturalHeight: number, fill: Fill) {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) data.set(fill(x, y), (y * width + x) * 4);
  return { width, height, naturalWidth, naturalHeight, data };
}
const inside = (x: number, y: number, w: number, h: number) => x > w * 0.25 && x < w * 0.75 && y > h * 0.25 && y < h * 0.75;

describe("logo display", () => {
  it("shows a white-on-transparent logo on a dark backdrop", () => {
    const logo = analyzeLogo(sample(48, 48, 540, 540, (x, y) => inside(x, y, 48, 48) ? [255, 255, 255, 255] : [0, 0, 0, 0]));
    expect(logo.lightOnTransparent).toBe(true);
    expect(logo.backdrop <= "#2").toBe(true);
    expect(parseInt(logo.backdrop.slice(1, 3), 16)).toBeLessThan(40);
  });
  it("shrinks a low-res logo on a white background and tiles it", () => {
    const logo = analyzeLogo(sample(48, 48, 192, 192, (x, y) => inside(x, y, 48, 48) ? [200, 30, 40, 255] : [255, 255, 255, 255]));
    expect(logo.layout).toBe("small");
    expect(logo.tile).toBe(true);
    expect(logo.scale).toBeLessThan(0.5);
    expect(logo.dominant).toBe("#c81e28");
  });
  it("treats a wordmark as a banner on its backdrop", () => {
    const logo = analyzeLogo(sample(48, 19, 1542, 622, (x, y) => inside(x, y, 48, 19) ? [20, 20, 20, 255] : [0, 0, 0, 0]));
    expect(logo.aspect).toBe("wide");
    expect(logo.layout).toBe("banner");
    expect(logo.scale).toBeGreaterThan(0.8);
  });
  it("uses the logo's own background colour when it is opaque and coloured", () => {
    const logo = analyzeLogo(sample(48, 48, 1000, 1000, (x, y) => inside(x, y, 48, 48) ? [255, 255, 255, 255] : [10, 90, 160, 255]));
    expect(logo.backdrop).toBe("#0a5aa0");
    expect(logo.layout).toBe("plain");
  });
  it("tints the backdrop toward the theme for coloured logos on transparency", () => {
    const fill: Fill = (x, y) => inside(x, y, 48, 48) ? [220, 40, 40, 255] : [0, 0, 0, 0];
    const dark = analyzeLogo(sample(48, 48, 600, 600, fill), false);
    const lightTheme = analyzeLogo(sample(48, 48, 600, 600, fill), true);
    expect(parseInt(dark.backdrop.slice(1, 3), 16)).toBeLessThan(80);
    expect(parseInt(lightTheme.backdrop.slice(1, 3), 16)).toBeGreaterThan(220);
    expect(dark.layout).toBe("plain");
  });

  it("never puts a blue logo on a dark-blue backdrop: contrast of the ink against the backdrop is at least 3:1", () => {
    const blue: [number, number, number] = [30, 80, 200];
    const logo = analyzeLogo(sample(48, 48, 540, 540, (x, y) => inside(x, y, 48, 48) ? [...blue, 255] : [0, 0, 0, 0]));
    const hexToRgb = (h: string): [number, number, number] => [1, 3, 5].map(i => parseInt(h.slice(i, i + 2), 16)) as [number, number, number];
    expect(logoContrast(hexToRgb(logo.backdrop), blue)).toBeGreaterThanOrEqual(LOGO_MIN_CONTRAST);
    // Light theme too (the light tint of a mid blue is far enough already; the rule must hold either way).
    const lightLogo = analyzeLogo(sample(48, 48, 540, 540, (x, y) => inside(x, y, 48, 48) ? [...blue, 255] : [0, 0, 0, 0]), true);
    expect(logoContrast(hexToRgb(lightLogo.backdrop), blue)).toBeGreaterThanOrEqual(LOGO_MIN_CONTRAST);
  });
  it("keeps a backdrop that already contrasts and swaps one that does not for a neutral plate", () => {
    expect(backdropWithContrast([245, 245, 245], [20, 40, 160])).toEqual([245, 245, 245]);
    const plate = backdropWithContrast([18, 30, 80], [30, 80, 200]);
    expect(logoContrast(plate, [30, 80, 200])).toBeGreaterThanOrEqual(LOGO_MIN_CONTRAST);
  });
});
