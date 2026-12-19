/**
 * Colours for the beat views, derived once from the cover (a 24x24 canvas sample, cached per artwork URL).
 * Every colour is adjusted until it reaches a minimum WCAG contrast against the surface it sits on, so a pale yellow cover
 * still gives a readable accent in the light theme.
 */
export interface CoverPalette {
  /** Accent for dark glass (light, saturated). */
  accent: string;
  /** Same hue for light glass (deeper). */
  accentLight: string;
  /** Second, analogous colour for gradients (shifted hue). */
  tint: string;
  tintLight: string;
  /** Deep, desaturated colour of the cover for tinting the glass. */
  deep: string;
  /** Tiny smooth image of the cover (data URL): the pre-blurred backdrop of the frosted strip. */
  blurUrl: string | null;
  /** Mean relative luminance of the cover (0 black .. 1 white): decides dark or light ink for lines drawn over the artwork. */
  luma: number;
}

type RGB = [number, number, number];
type HSL = [number, number, number];

export function rgbToHsl([r, g, b]: RGB): HSL {
  r /= 255; g /= 255; b /= 255;
  const max = Math.max(r, g, b), min = Math.min(r, g, b), l = (max + min) / 2, d = max - min;
  if (d === 0) return [0, 0, l];
  const s = d / (1 - Math.abs(2 * l - 1));
  const h = max === r ? ((g - b) / d + (g < b ? 6 : 0)) : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [h * 60, s, l];
}
export function hslToRgb([h, s, l]: HSL): RGB {
  h = ((h % 360) + 360) % 360;
  const c = (1 - Math.abs(2 * l - 1)) * s, x = c * (1 - Math.abs((h / 60) % 2 - 1)), m = l - c / 2;
  const [r, g, b] = h < 60 ? [c, x, 0] : h < 120 ? [x, c, 0] : h < 180 ? [0, c, x] : h < 240 ? [0, x, c] : h < 300 ? [x, 0, c] : [c, 0, x];
  return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}
export const toHex = (rgb: RGB) => "#" + rgb.map(v => Math.max(0, Math.min(255, v)).toString(16).padStart(2, "0")).join("");
export function relativeLuminance([r, g, b]: RGB): number {
  const lin = (v: number) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
export function contrastRatio(a: RGB, b: RGB): number {
  const [hi, lo] = [relativeLuminance(a), relativeLuminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}
/** Moves lightness (keeping hue and saturation) toward lighter or darker until the contrast against `bg` is reached. */
export function ensureContrast(hsl: HSL, bg: RGB, min: number, direction: "lighter" | "darker"): RGB {
  let [h, s, l] = hsl;
  for (let i = 0; i < 40; i++) {
    const rgb = hslToRgb([h, s, l]);
    if (contrastRatio(rgb, bg) >= min) return rgb;
    l = direction === "lighter" ? Math.min(1, l + 0.02) : Math.max(0, l - 0.02);
    if (direction === "lighter" && l >= 1 || direction === "darker" && l <= 0) break;
  }
  return hslToRgb([h, s, l]);
}

const DARK_GLASS: RGB = [18, 18, 24];
const LIGHT_GLASS: RGB = [246, 244, 241];
/** A neutral, slightly warm palette for grey covers and missing artwork. */
export const NEUTRAL_HUE = 38;

/** Palette from RGBA pixels. Hue is voted by chroma-weighted histogram, so a small saturated detail beats a big grey area. */
export function paletteFromPixels(data: ArrayLike<number>): Omit<CoverPalette, "blurUrl"> {
  const bins = new Float64Array(24), sat = new Float64Array(24);
  let avg: [number, number, number, number] = [0, 0, 0, 0];
  for (let i = 0; i + 3 < data.length; i += 4) {
    if (data[i + 3]! < 128) continue;
    const rgb: RGB = [data[i]!, data[i + 1]!, data[i + 2]!];
    avg = [avg[0] + rgb[0], avg[1] + rgb[1], avg[2] + rgb[2], avg[3] + 1];
    const [h, s, l] = rgbToHsl(rgb);
    const w = s * (1 - Math.abs(2 * l - 1)) ** 1.5; // chroma, ignoring near-black and near-white
    if (w < 0.02) continue;
    const bin = Math.floor(h / 15) % 24;
    bins[bin]! += w; sat[bin]! += w * s;
  }
  const total = bins.reduce((a, b) => a + b, 0);
  let top = -1, second = -1;
  for (let i = 0; i < 24; i++) if (top < 0 || bins[i]! > bins[top]!) top = i;
  for (let i = 0; i < 24; i++) { const gap = Math.min((i - top + 24) % 24, (top - i + 24) % 24); if (gap >= 3 && (second < 0 || bins[i]! > bins[second]!)) second = i; }
  const colourful = total > 0.6 && top >= 0;
  const hue = colourful ? (top + 0.5) * 15 : NEUTRAL_HUE;
  const meanSat = colourful ? Math.min(1, sat[top]! / Math.max(bins[top]!, 1e-6)) : 0.12;
  const s = colourful ? Math.max(0.5, Math.min(0.85, meanSat)) : 0.12;
  const hue2 = colourful && second >= 0 && bins[second]! > bins[top]! * 0.35 ? (second + 0.5) * 15 : hue + 32;
  const accent = ensureContrast([hue, s, 0.66], DARK_GLASS, 7, "lighter");
  const accentLight = ensureContrast([hue, Math.min(0.9, s + 0.1), 0.38], LIGHT_GLASS, 4.5, "darker");
  const tint = ensureContrast([hue2, Math.max(0.35, s - 0.1), 0.78], DARK_GLASS, 7, "lighter");
  const tintLight = ensureContrast([hue2, Math.max(0.4, s), 0.46], LIGHT_GLASS, 3.2, "darker");
  const count = Math.max(1, avg[3]);
  const [ah, as] = rgbToHsl([avg[0] / count, avg[1] / count, avg[2] / count]);
  const deep = hslToRgb([colourful ? ah : hue, Math.min(0.55, as), 0.1]);
  let lumSum = 0, lumN = 0;
  for (let i = 0; i + 3 < data.length; i += 4) { if (data[i + 3]! < 128) continue; lumSum += relativeLuminance([data[i]!, data[i + 1]!, data[i + 2]!]); lumN++; }
  return { accent: toHex(accent), accentLight: toHex(accentLight), tint: toHex(tint), tintLight: toHex(tintLight), deep: toHex(deep), luma: lumN ? lumSum / lumN : 0.1 };
}

export const FALLBACK_PALETTE: CoverPalette = { ...paletteFromPixels([]), blurUrl: null };

const cache = new Map<string, Promise<CoverPalette>>();
const SAMPLE = 24;

/** One small canvas sample per artwork URL (cached); cross-origin or failing images give the neutral palette. */
export function loadCoverPalette(url: string | null | undefined): Promise<CoverPalette> {
  if (!url || typeof document === "undefined") return Promise.resolve(FALLBACK_PALETTE);
  const hit = cache.get(url);
  if (hit) return hit;
  const promise = new Promise<CoverPalette>(resolve => {
    const img = new Image();
    if (!url.startsWith("data:") && !url.startsWith("blob:")) img.crossOrigin = "anonymous";
    img.decoding = "async";
    img.onload = () => {
      try {
        const canvas = document.createElement("canvas");
        canvas.width = SAMPLE; canvas.height = SAMPLE;
        const ctx = canvas.getContext("2d", { willReadFrequently: true });
        if (!ctx) return resolve(FALLBACK_PALETTE);
        // The visible cover is a centre square crop; sample the same crop.
        const side = Math.min(img.naturalWidth, img.naturalHeight) || SAMPLE;
        ctx.drawImage(img, (img.naturalWidth - side) / 2, (img.naturalHeight - side) / 2, side, side, 0, 0, SAMPLE, SAMPLE);
        const { data } = ctx.getImageData(0, 0, SAMPLE, SAMPLE);
        resolve({ ...paletteFromPixels(data), blurUrl: canvas.toDataURL("image/png") });
      } catch { resolve(FALLBACK_PALETTE); }
    };
    img.onerror = () => resolve(FALLBACK_PALETTE);
    img.src = url;
  });
  if (cache.size >= 48) cache.delete(cache.keys().next().value!);
  cache.set(url, promise);
  return promise;
}
