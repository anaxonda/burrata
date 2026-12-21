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
const AMBER_HUE = 30;
const INK_DARK: RGB = [16, 20, 15];
const INK_LIGHT: RGB = [255, 255, 255];

const GLASS_ALPHA_DARK = 0.66, GLASS_ALPHA_LIGHT = 0.78;
const composite = (top: RGB, under: RGB, alpha: number): RGB => top.map((v, i) => Math.round(v * alpha + under[i]! * (1 - alpha))) as RGB;

/** Lowest accent-on-glass contrast halfway through a cross-fade between two tints (colours blend linearly in CSS). The glass is translucent,
 *  so the blended glass (with its blended alpha) is composited over every artwork colour either tint sits on. */
export function crossfadeMidpointContrast(from: CoverTint, to: CoverTint): number {
  const parse = (t: CoverTint): { rgb: RGB; alpha: number } => {
    const n = (t.glass.match(/[\d.]+/g) ?? []).map(Number);
    return { rgb: [n[0] ?? 0, n[1] ?? 0, n[2] ?? 0], alpha: n[3] ?? 1 };
  };
  const mix = (a: RGB, b: RGB): RGB => a.map((v, i) => Math.round((v + b[i]!) / 2)) as RGB;
  const fromGlass = parse(from), toGlass = parse(to);
  const glass = mix(fromGlass.rgb, toGlass.rgb), alpha = (fromGlass.alpha + toGlass.alpha) / 2;
  const accent = mix(hexToRgb(from.accent), hexToRgb(to.accent));
  const unders = [...(from.under ?? []), ...(to.under ?? [])].map(hexToRgb);
  return Math.min(contrastRatio(accent, glass), ...unders.map(under => contrastRatio(accent, composite(glass, under, alpha))));
}

export interface CoverTint {
  accent: string;
  /** Text and icons on an accent fill. */
  accentInk: string;
  /** Translucent, tinted panel surface. */
  glass: string;
  /** Hover and raised rows inside the glass. */
  raised: string;
  /** Artwork colours the glass sits over (hex), for the cross-fade midpoint check. */
  under?: string[];
}

/** Colours for `palette` on the dark or light theme, or null when the contrast guard cannot be satisfied. */
export function coverTint(palette: Pick<CoverPalette, "accent" | "accentLight" | "deep">, theme: "dark" | "light"): CoverTint | null {
  const dark = theme === "dark";
  const [h, s] = rgbToHsl(hexToRgb(dark ? palette.accent : palette.accentLight));
  if (s < MIN_SATURATION) return null;
  // Light theme, yellow/olive covers: darkening yellow to 4.5:1 gives a muddy olive-brown; an amber of the same family reads cleanly.
  const amber = !dark && h >= 38 && h <= 80;
  const [, deepSat] = rgbToHsl(hexToRgb(palette.deep));
  // The glass the accent must read on: the darkest (or lightest) tinted surface, not the cover.
  const surface = dark ? hslToRgb([h, Math.min(0.45, Math.max(0.12, deepSat)), 0.11]) : hslToRgb([h, 0.3, 0.94]);
  // The glass is translucent: what the accent really sits on is the surface composited over the artwork behind it. Check the worst of the
  // cover's own colours (lightest under dark glass, darkest under light glass), which is never easier than the opaque surface.
  const alpha = dark ? GLASS_ALPHA_DARK : GLASS_ALPHA_LIGHT;
  const behind = [palette.accent, palette.accentLight, palette.deep].map(hexToRgb).map(c => composite(surface, c, alpha));
  const worst = behind.reduce((w, c) => (contrastRatio(c, [0, 0, 0]) > contrastRatio(w, [0, 0, 0])) === dark ? c : w, surface);
  const base = rgbToHsl(hexToRgb(dark ? palette.accent : palette.accentLight));
  const accentRgb = ensureContrast(amber ? [AMBER_HUE, Math.max(base[1], 0.85), base[2]] : base, worst, 4.5, dark ? "lighter" : "darker");
  if ([surface, ...behind].some(bg => contrastRatio(accentRgb, bg) < 4.5)) return null;
  const ink = [INK_DARK, INK_LIGHT].map(c => ({ c, r: contrastRatio(c, accentRgb) })).sort((a, b) => b.r - a.r)[0]!;
  if (ink.r < 4.5) return null;
  const [sr, sg, sb] = surface;
  return {
    accent: toHex(accentRgb), accentInk: toHex(ink.c),
    glass: `rgb(${sr} ${sg} ${sb} / ${alpha})`,
    under: [palette.accent, palette.accentLight, palette.deep],
    raised: dark ? "rgb(255 255 255 / 0.08)" : "rgb(0 0 0 / 0.06)",
  };
}

/** Whether the tint applies now: the setting against the screen the player is on. */
export const coverTintActive = (mode: CoverTintMode, fullscreen: boolean) => mode === "everywhere" || (mode === "fullscreen" && fullscreen);
