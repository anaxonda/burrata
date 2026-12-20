/**
 * Cover-tinted player chrome: the cover palette (cover-palette.ts, computed once per cover) becomes a handful of CSS colours that the
 * Now Playing / player chrome picks up from custom properties on the app shell. Every accent is checked against the glass it sits on
 * (WCAG 3:1 for components, 4.5:1 for anything that colours text, which is how --accent is used); a palette that cannot pass, or is too grey,
 * yields null and the theme colours stay.
 */
import { contrastRatio, ensureContrast, hslToRgb, rgbToHsl, toHex, type CoverPalette } from "./cover-palette";

export type CoverTintMode = "fullscreen" | "everywhere" | "off";
export const coverTintKey = "burrata.np-cover-tint.v1";
export const parseCoverTintMode = (value: string | null | undefined): CoverTintMode => value === "everywhere" || value === "off" ? value : "fullscreen";
export function loadCoverTintMode(storage: Pick<Storage, "getItem"> | undefined = globalThis.localStorage): CoverTintMode {
  try { return parseCoverTintMode(storage?.getItem(coverTintKey)); } catch { return "fullscreen"; }
}

type RGB = [number, number, number];
const hexToRgb = (hex: string): RGB => [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16)) as RGB;
/** Below this saturation the accent would just look grey: keep the theme accent instead. */
const MIN_SATURATION = 0.22;
const INK_DARK: RGB = [16, 20, 15];
const INK_LIGHT: RGB = [255, 255, 255];

export interface CoverTint {
  accent: string;
  /** Text and icons on an accent fill. */
  accentInk: string;
  /** Translucent, tinted panel surface. */
  glass: string;
  /** Hover and raised rows inside the glass. */
  raised: string;
}

/** Colours for `palette` on the dark or light theme, or null when the contrast guard cannot be satisfied. */
export function coverTint(palette: Pick<CoverPalette, "accent" | "accentLight" | "deep">, theme: "dark" | "light"): CoverTint | null {
  const dark = theme === "dark";
  const [h, s] = rgbToHsl(hexToRgb(dark ? palette.accent : palette.accentLight));
  if (s < MIN_SATURATION) return null;
  const [, deepSat] = rgbToHsl(hexToRgb(palette.deep));
  // The glass the accent must read on: the darkest (or lightest) tinted surface, not the cover.
  const surface = dark ? hslToRgb([h, Math.min(0.45, Math.max(0.12, deepSat)), 0.11]) : hslToRgb([h, 0.3, 0.94]);
  const accentRgb = ensureContrast(rgbToHsl(hexToRgb(dark ? palette.accent : palette.accentLight)), surface, 4.5, dark ? "lighter" : "darker");
  if (contrastRatio(accentRgb, surface) < 4.5) return null;
  const ink = [INK_DARK, INK_LIGHT].map(c => ({ c, r: contrastRatio(c, accentRgb) })).sort((a, b) => b.r - a.r)[0]!;
  if (ink.r < 4.5) return null;
  const [sr, sg, sb] = surface;
  return {
    accent: toHex(accentRgb), accentInk: toHex(ink.c),
    glass: `rgb(${sr} ${sg} ${sb} / ${dark ? 0.66 : 0.78})`,
    raised: dark ? "rgb(255 255 255 / 0.08)" : "rgb(0 0 0 / 0.06)",
  };
}

/** Whether the tint applies now: the setting against the screen the player is on. */
export const coverTintActive = (mode: CoverTintMode, fullscreen: boolean) => mode === "everywhere" || (mode === "fullscreen" && fullscreen);
