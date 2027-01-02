// @vitest-environment jsdom
// @ts-expect-error The app's TypeScript config carries no Node types; this runs in Node.
import { readFileSync } from "node:fs";
import { beforeEach, expect, it, vi } from "vitest";
import { DEFAULT_PRINT_THEME, loadPrintTheme, pageKind, PRINT_PALETTES, PRINT_THEME_KEY, ravePaperColor, ravePaperFor, savePrintTheme } from "./print-theme";
import { darkBackdropVeil, cachedPageTheme, pageColour, PAGE_THEME_KEY, resetPageTone, setNowPlayingPage, setPageControls, setPageTheme } from "./page-tone";

const meta = () => document.querySelector('meta[name="theme-color"]')!.getAttribute("content");
const shown = () => [document.documentElement.style.backgroundColor, document.body.style.backgroundColor, meta()];
const rgb = (hex: string) => `rgb(${[1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16)).join(", ")})`;
const all = (hex: string) => [rgb(hex), rgb(hex), hex];
const cover = { ambient: true, floor: { dark: [200, 40, 40] as [number, number, number], light: [220, 60, 60] as [number, number, number] }, luma: 0.3 };

beforeEach(() => {
  localStorage.clear();
  document.head.innerHTML = '<meta name="theme-color" content="#0e1311" />';
  document.documentElement.removeAttribute("style");
  document.body.removeAttribute("style");
  setPageControls(true);
  resetPageTone();
});

it("follows the theme on html, body and theme-color, and remembers it for the next start", () => {
  expect(shown()).toEqual(all("#0e1311"));
  setPageTheme("light", false); expect(shown()).toEqual(all("#f2f5ef")); expect(cachedPageTheme()).toBe("light");
  setPageTheme("system", true); expect(shown()).toEqual(all("#f2f5ef"));
  setPageTheme("system", false); expect(shown()).toEqual(all("#0e1311")); expect(cachedPageTheme()).toBe("system");
});

it("takes the bottom colour of Now Playing, follows the song and the theme, and returns on close", () => {
  setPageTheme("light", false);
  setNowPlayingPage(cover); const first = pageColour("light", cover); expect(shown()).toEqual(all(first));
  expect(first).not.toBe("#f2f5ef");
  setNowPlayingPage({ ...cover, floor: { dark: [0, 0, 200], light: [40, 40, 220] } }); expect(meta()).not.toBe(first);
  setNowPlayingPage(cover); setPageTheme("dark", false); expect(shown()).toEqual(all(pageColour("dark", cover)));
  setNowPlayingPage(null); expect(shown()).toEqual(all("#0e1311"));
});

it("stays close to the base in the dark theme, and ignores the cover on a black background", () => {
  const dark = pageColour("dark", cover);
  [1, 3, 5].forEach((i, c) => expect(Math.abs(parseInt(dark.slice(i, i + 2), 16) - [14, 19, 17][c]!)).toBeLessThan(10));
  expect(pageColour("dark", { ...cover, ambient: false })).toBe("#0e1311");
  expect(pageColour("light", { ...cover, ambient: false })).toBe("#f7f9f5");
});

it("drops the footer's scrim while the playback controls are hidden", () => {
  setPageTheme("light", false); setNowPlayingPage(cover);
  setPageControls(false); expect(meta()).toBe(pageColour("light", cover, false)); expect(meta()).not.toBe(pageColour("light", cover));
  setPageControls(true); expect(meta()).toBe(pageColour("light", cover));
});

it("sets a light page before the app loads only when the last theme was light", () => {
  const script = readFileSync("public/page-tone.js", "utf8") as string;
  const matches = vi.fn(() => ({ matches: false }));
  vi.stubGlobal("matchMedia", matches);
  const boot = (value: string | null) => {
    document.documentElement.removeAttribute("style");
    document.head.innerHTML = '<meta name="theme-color" content="#0e1311" />';
    if (value) localStorage.setItem(PAGE_THEME_KEY, value); else localStorage.clear();
    new Function(script)();
    return [document.documentElement.style.backgroundColor, meta()];
  };
  expect(boot(null)).toEqual(["", "#0e1311"]);
  expect(boot("dark")).toEqual(["", "#0e1311"]);
  expect(boot("light")).toEqual([rgb("#f2f5ef"), "#f2f5ef"]);
  expect(boot("system")).toEqual(["", "#0e1311"]);
  matches.mockReturnValue({ matches: true });
  expect(boot("system")).toEqual([rgb("#f2f5ef"), "#f2f5ef"]);
  vi.unstubAllGlobals();
});

it("lifts the veil for a dark cover only, so its colour shows and white text keeps its contrast on a bright one", () => {
  expect(darkBackdropVeil(0.9)).toEqual({ opacity: 0.5, top: 0.45, bottom: 0.85 });
  const dark = darkBackdropVeil(0.03);
  expect(dark.opacity).toBeGreaterThan(0.7);
  expect(dark.bottom).toBeLessThan(0.65);
  expect(darkBackdropVeil(0.15).opacity).toBeLessThan(dark.opacity);
});

const printRule = (value: string) => (readFileSync("src/style.css", "utf8") as string)
  .match(new RegExp(`\\[data-print-palette${value ? `="${value}"` : ""}\\] \\{([^}]+)\\}`))?.[1] ?? "";

it.each(PRINT_PALETTES)("matches $label across the saved preference, before first paint, and after mount", ({ value, page }) => {
  const expected = "#" + page.map(channel => channel.toString(16).padStart(2, "0")).join("");
  const script = readFileSync("public/page-tone.js", "utf8") as string;
  expect(printRule(value)).toContain(`--base: ${expected};`);

  savePrintTheme({ enabled: true, palette: value, corners: "round" });
  expect(loadPrintTheme()).toEqual({ enabled: true, palette: value, corners: "round" });
  new Function(script)();
  expect(document.documentElement.style.backgroundColor).toBe(rgb(expected));
  expect(meta()).toBe(expected);

  setPageTheme("dark", false, value);
  expect(shown()).toEqual(all(expected));
  expect(cachedPageTheme()).toBe("dark");
  setNowPlayingPage(cover);
  expect(shown()).toEqual(all(pageColour("light", cover, true, value)));
  setNowPlayingPage(null);
  expect(shown()).toEqual(all(expected));

  savePrintTheme({ ...DEFAULT_PRINT_THEME });
  expect(localStorage.getItem(PRINT_THEME_KEY)).toBeNull();
  setPageTheme("dark", false);
  expect(shown()).toEqual(all("#0e1311"));
});

it.each([
  { rave: "rave", choice: "dark", colour: "#fbe53a", scheme: "light", ambientTheme: "light" },
  { rave: "rave-dark", choice: "light", colour: "#000000", scheme: "dark", ambientTheme: "dark" },
] as const)("uses $rave at first paint and after mount, regardless of the base theme", ({ rave, choice, colour, scheme, ambientTheme }) => {
  savePrintTheme({ ...DEFAULT_PRINT_THEME, preset: rave });
  expect(loadPrintTheme().preset).toBe(rave);
  localStorage.setItem(PAGE_THEME_KEY, choice);
  new Function(readFileSync("public/page-tone.js", "utf8") as string)();
  expect(document.documentElement.style.backgroundColor).toBe(rgb(colour));
  expect(document.documentElement.style.colorScheme).toBe(scheme);
  expect(meta()).toBe(colour);

  setPageTheme(choice, choice === "light", rave);
  expect(shown()).toEqual(all(colour));
  expect(cachedPageTheme()).toBe(choice);
  setNowPlayingPage(cover);
  expect(shown()).toEqual(all(pageColour(ambientTheme, cover, true, rave)));
  setNowPlayingPage(null);

  const radioPaper = ravePaperFor(pageKind("radio"));
  setPageTheme(choice, choice === "light", rave, radioPaper);
  expect(shown()).toEqual(all(rave === "rave-dark" ? colour : "#ff9f90"));
  savePrintTheme({ ...DEFAULT_PRINT_THEME });
  setPageTheme(choice, choice === "light");
  expect(shown()).toEqual(all(choice === "light" ? "#f2f5ef" : "#0e1311"));
  expect(document.documentElement.style.colorScheme).toBe("");
});

it("gives each kind of page its paper: by what the page is about, never by what plays", () => {
  const paper = (...page: Parameters<typeof pageKind>) => ravePaperColor(ravePaperFor(pageKind(...page)));
  const yellow = "#fbe53a", sky = "#86d5f7", orange = "#ffb766", green = "#a2e8a8", lime = "#d6f45f", coral = "#ff9f90";
  expect([paper("library", "tracks"), paper("settings"), paper("history"), paper("downloads"), paper("directory-browser")]).toEqual(Array(5).fill(yellow));
  expect([paper("library", "albums"), paper("library", "artists", "album"), paper("search", undefined, "album")]).toEqual(Array(3).fill(sky));
  expect([paper("library", "artists"), paper("artist"), paper("works"), paper("library", "works"), paper("library", "albums", "artist")]).toEqual(Array(5).fill(orange));
  expect([paper("collections"), paper("favorites"), paper("library", "playlists")]).toEqual(Array(3).fill(green));
  expect([paper("search"), paper("charts"), paper("source-browser")]).toEqual(Array(3).fill(lime));
  expect([paper("radio"), paper("concerts"), paper("places")]).toEqual(Array(3).fill(coral));
  // the phone's Playlists and Radio sections sit over the Library's track list and have their own paper
  expect([paper("library", "tracks", null, "playlists"), paper("library", "tracks", null, "radio"), paper("library", "tracks", null, "tracks")]).toEqual([green, coral, yellow]);
});

it("washes cover colour over the page fully in Dark and Light, weakly in Print, not at all elsewhere", () => {
  const plain = pageColour("light", { ...cover, ambient: false }, false, "rose");
  const strength = (palette: Parameters<typeof pageColour>[3]) => pageColour("light", cover, false, palette);
  expect(strength("rose")).not.toBe(plain);
  for (const flat of ["rave", "rave-dark", "okabe-ito", "monochrome", "monochrome-dark"] as const) {
    expect(pageColour("dark", cover, true, flat), flat).toBe(pageColour("dark", { ...cover, ambient: false }, true, flat));
  }
});

it("keeps an existing Print record ahead of an invalid or conflicting saved Rave value", () => {
  const boot = new Function(readFileSync("public/page-tone.js", "utf8") as string);
  localStorage.setItem(PRINT_THEME_KEY, '{"enabled":true,"palette":"rose","corners":"round","rave":"rave-dark"}');
  expect(loadPrintTheme()).toEqual({ enabled: true, palette: "rose", corners: "round" });
  boot();
  expect(meta()).toBe("#ffdce6");
  localStorage.setItem(PRINT_THEME_KEY, '{"rave":"unrecognized"}');
  expect(loadPrintTheme()).toEqual(DEFAULT_PRINT_THEME);
});

it("migrates a saved Rave choice while preferring the new validated preset", () => {
  const boot = new Function(readFileSync("public/page-tone.js", "utf8") as string);
  const saved = { ...DEFAULT_PRINT_THEME, palette: "rose", corners: "round", rave: "rave-dark" };
  localStorage.setItem(PRINT_THEME_KEY, JSON.stringify({ ...saved, preset: "unrecognized" }));
  expect(loadPrintTheme()).toEqual({ enabled: false, palette: "rose", corners: "round", preset: "rave-dark" });
  boot();
  expect(meta()).toBe("#000000");

  localStorage.setItem(PRINT_THEME_KEY, JSON.stringify({ ...saved, preset: "okabe-ito" }));
  expect(loadPrintTheme().preset).toBe("okabe-ito");
  boot();
  expect(meta()).toBe("#141414");
});

it.each([
  { choice: "dark", systemLight: true, scheme: "dark", colour: "#141414" },
  { choice: "light", systemLight: false, scheme: "light", colour: "#f7f7f5" },
  { choice: "system", systemLight: true, scheme: "light", colour: "#f7f7f5" },
  { choice: "system", systemLight: false, scheme: "dark", colour: "#141414" },
] as const)("keeps Okabe–Ito aligned with $choice (system light $systemLight) from first paint", ({ choice, systemLight, scheme, colour }) => {
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: systemLight })));
  try {
    savePrintTheme({ ...DEFAULT_PRINT_THEME, preset: "okabe-ito" });
    localStorage.setItem(PAGE_THEME_KEY, choice);
    new Function(readFileSync("public/page-tone.js", "utf8") as string)();
    expect(document.documentElement.style.backgroundColor).toBe(rgb(colour));
    expect(document.documentElement.style.colorScheme).toBe(scheme);
    expect(meta()).toBe(colour);

    setPageTheme(choice, systemLight, "okabe-ito");
    expect(shown()).toEqual(all(colour));
    expect(document.documentElement.style.colorScheme).toBe(scheme);
    expect(cachedPageTheme()).toBe(choice);
    setNowPlayingPage(cover);
    expect(shown()).toEqual(all(pageColour(scheme, cover, true, "okabe-ito")));
    setNowPlayingPage(null);
    expect(shown()).toEqual(all(colour));
  } finally {
    vi.unstubAllGlobals();
  }
});

it.each([
  { preset: "monochrome", choice: "dark", colour: "#f5f5f5", scheme: "light" },
  { preset: "monochrome-dark", choice: "light", colour: "#121212", scheme: "dark" },
] as const)("starts in $preset regardless of the base preference and keeps player chrome neutral", ({ preset, choice, colour, scheme }) => {
  savePrintTheme({ ...DEFAULT_PRINT_THEME, preset });
  localStorage.setItem(PAGE_THEME_KEY, choice);
  new Function(readFileSync("public/page-tone.js", "utf8") as string)();
  expect(document.documentElement.style.backgroundColor).toBe(rgb(colour));
  expect(meta()).toBe(colour);
  expect(document.documentElement.style.colorScheme).toBe(scheme);
  setPageTheme(choice, false, preset);
  expect(shown()).toEqual(all(colour));

  setNowPlayingPage(cover);
  expect(meta()).toMatch(/^#([a-f0-9]{2})\1\1$/);
  setNowPlayingPage(null);
  expect(shown()).toEqual(all(colour));
  expect(cachedPageTheme()).toBe(choice);
});

it("falls back to safe default palette and corners when a saved choice is invalid", () => {
  localStorage.setItem(PRINT_THEME_KEY, '{"enabled":true,"palette":"constructor","corners":"unknown"}');
  expect(loadPrintTheme()).toEqual({ ...DEFAULT_PRINT_THEME, enabled: true });
  new Function(readFileSync("public/page-tone.js", "utf8") as string)();
  expect(meta()).toBe("#fff2ad");
  localStorage.setItem(PRINT_THEME_KEY, "{");
  expect(loadPrintTheme()).toEqual(DEFAULT_PRINT_THEME);
});

function tokens(rule: string) {
  return Object.fromEntries([...rule.matchAll(/--([\w-]+):\s*(#[a-f\d]{3,6});/gi)].map(([, key, colour]) => [key, colour]));
}

function luminance(hex: string) {
  const hexChannels = hex.length === 4 ? [...hex.slice(1)].map(channel => channel.repeat(2)) : hex.slice(1).match(/../g)!;
  const channels = hexChannels.map(channel => parseInt(channel, 16) / 255);
  const linear = channels.map(channel => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4);
  return linear[0]! * 0.2126 + linear[1]! * 0.7152 + linear[2]! * 0.0722;
}

function contrast(first: string, second: string) {
  const a = luminance(first);
  const b = luminance(second);
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

it.each(PRINT_PALETTES)("keeps $label text, accent, focus and control edges readable on all paper colors", ({ value }) => {
  const colours = { ...tokens(printRule("")), ...tokens(printRule(value)) };
  for (const background of ["base", "surface", "raised"]) {
    for (const foreground of ["text", "muted", "accent", "danger", "warning", "success"]) {
      expect(contrast(colours[foreground]!, colours[background]!)).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrast(colours.edge!, colours[background]!)).toBeGreaterThanOrEqual(3);
  }
  expect(contrast(colours["accent-ink"]!, colours.accent!)).toBeGreaterThanOrEqual(4.5);
});
