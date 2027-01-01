/**
 * The colour of the page itself (html and body) and of <meta name="theme-color">. Safari paints the area around its
 * floating buttons with it, not with what the app draws, so it follows the screen: the theme's base colour, and in full
 * Now Playing the colour the view ends in at the bottom. public/page-tone.js sets the first one before anything loads.
 */
import { isMonochromePreset, isRavePreset, palettePrefersLight, PRINT_PALETTES, RAVE_PAPERS, type AppearancePalette, type RavePaper } from "./print-theme";

export type PageThemeChoice = "dark" | "light" | "system";
type Theme = "dark" | "light";
type RGB = readonly [number, number, number];
export interface NowPlayingPage {
  /** The blurred cover behind the view (false: plain colour). */ ambient: boolean;
  /** Bottom colour of the baked backdrop (lib/soft-backdrop.ts), per theme; null while there is none. */ floor: { dark: RGB; light: RGB } | null;
  /** Mean luminance of the cover. */ luma: number;
}

export const PAGE_THEME_KEY = "burrata.page-theme.v1";
/** `--base` of the two themes (style.css). */
export const PAGE_BASE: Record<Theme, RGB> = { dark: [16, 20, 18], light: [246, 248, 244] };
const OKABE_ITO_BASE: Record<Theme, RGB> = { dark: [23, 26, 31], light: [245, 247, 250] };
const WHITE: RGB = [255, 255, 255];

/** Light theme: pastel strength of the backdrop; near-black covers fade to a faint tint instead of a grey slab. */
export const lightBackdropOpacity = (luma: number) => (0.16 + Math.min(Math.max(luma, 0), 0.5) * 0.84).toFixed(2);

/** Dark theme: a dark cover needs a light veil to be seen at all; a bright one keeps the heavy veil that white text needs. */
export function darkBackdropVeil(luma: number): { opacity: number; top: number; bottom: number } {
  const t = Math.min(1, Math.max(0, (luma - 0.06) / 0.24));
  const mix = (dim: number, bright: number) => Math.round((dim + (bright - dim) * t) * 100) / 100;
  return { opacity: mix(0.8, 0.5), top: mix(0.3, 0.45), bottom: mix(0.58, 0.85) };
}

function over(under: RGB, top: RGB, alpha: number): RGB {
  const blend = (i: 0 | 1 | 2) => under[i] + (top[i] - under[i]) * alpha;
  return [blend(0), blend(1), blend(2)];
}
const hex = (rgb: RGB) => "#" + rgb.map(v => Math.round(v).toString(16).padStart(2, "0")).join("");

/** The same layers, in the same order, that NowPlayingView.svelte paints along its bottom edge. */
export function pageColour(theme: Theme, now: NowPlayingPage | null, controls = true, palette: AppearancePalette | null = null, paper: RavePaper = "yellow"): string {
  const base = palette === "rave" ? RAVE_PAPERS[paper] : palette === "rave-dark" ? [0, 0, 0] as const
    : palette === "okabe-ito" ? OKABE_ITO_BASE[theme]
    : palette === "monochrome" ? [247, 247, 247] as const : palette === "monochrome-dark" ? [23, 23, 23] as const
    : PRINT_PALETTES.find(option => option.value === palette)?.page ?? PAGE_BASE[theme];
  const light = palettePrefersLight(palette, theme === "light");
  if (!now) return hex(base);
  let colour = base;
  const greyChrome = isMonochromePreset(palette);
  if (now.ambient) {
    const veil = darkBackdropVeil(now.luma);
    if (light) colour = over(WHITE, base, 0.22); // .np-backdrop
    if (now.floor) {
      const floor = now.floor[light ? "light" : "dark"];
      const grey = 0.2126 * floor[0] + 0.7152 * floor[1] + 0.0722 * floor[2];
      colour = over(colour, greyChrome ? [grey, grey, grey] : floor, light ? Number(lightBackdropOpacity(now.luma)) : veil.opacity); // .np-backdrop-crop
    }
    colour = light ? over(colour, WHITE, 0.42) : over(colour, base, veil.bottom); // .np-backdrop::after
  }
  if (controls) colour = light ? over(colour, WHITE, 0.4) : over(colour, base, 0.4); // the Now Playing footer's scrim, gone with the controls
  return hex(colour);
}

let theme: Theme = "dark";
let appearancePalette: AppearancePalette | null = null;
let ravePaper: RavePaper = "yellow";
let nowPlaying: NowPlayingPage | null = null;
let controlsShown = true;

function paint() {
  const colour = pageColour(theme, nowPlaying, controlsShown, appearancePalette, ravePaper);
  document.documentElement.style.backgroundColor = colour;
  document.documentElement.style.colorScheme = appearancePalette === "okabe-ito" || isRavePreset(appearancePalette) || isMonochromePreset(appearancePalette)
    ? (palettePrefersLight(appearancePalette, theme === "light") ? "light" : "dark") : "";
  document.body.style.backgroundColor = colour;
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", colour);
}

export const systemPrefersLight = () => typeof window !== "undefined" && typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: light)").matches;

/** The theme last shown here, so the next start begins with it. */
export function cachedPageTheme(): PageThemeChoice | null {
  try {
    const value = localStorage.getItem(PAGE_THEME_KEY);
    return value === "dark" || value === "light" || value === "system" ? value : null;
  } catch { return null; }
}

export function setPageTheme(choice: string, systemLight: boolean, palette: AppearancePalette | null = null, paper: RavePaper = "yellow") {
  try { localStorage.setItem(PAGE_THEME_KEY, choice); } catch { /* storage unavailable */ }
  theme = choice === "light" || choice === "system" && systemLight ? "light" : "dark";
  appearancePalette = palette;
  ravePaper = paper;
  paint();
}

/** Full Now Playing is open (or null: closed). */
export function setNowPlayingPage(next: NowPlayingPage | null) {
  nowPlaying = next;
  paint();
}

/** The playback controls hid or came back (their scrim goes with them). */
export function setPageControls(shown: boolean) {
  controlsShown = shown;
  paint();
}

/** The pairing and party guest pages follow the system theme (guest-tokens.css), whatever the app last used here. */
export function followSystemPageTone() {
  appearancePalette = null;
  const query = typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: light)") : null;
  const update = () => { theme = query?.matches ? "light" : "dark"; paint(); };
  update();
  query?.addEventListener("change", update);
}

/** The plain start-up and failure messages are light text: they stay on the default dark page. */
export function resetPageTone() {
  theme = "dark";
  appearancePalette = null;
  nowPlaying = null;
  paint();
}
