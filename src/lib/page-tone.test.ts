// @vitest-environment jsdom
// @ts-expect-error The app's TypeScript config carries no Node types; this runs in Node.
import { readFileSync } from "node:fs";
import { beforeEach, expect, it, vi } from "vitest";
import { darkBackdropVeil, cachedPageTheme, pageColour, PAGE_THEME_KEY, resetPageTone, setNowPlayingPage, setPageControls, setPageTheme } from "./page-tone";

const meta = () => document.querySelector('meta[name="theme-color"]')!.getAttribute("content");
const shown = () => [document.documentElement.style.backgroundColor, document.body.style.backgroundColor, meta()];
const rgb = (hex: string) => `rgb(${[1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16)).join(", ")})`;
const all = (hex: string) => [rgb(hex), rgb(hex), hex];
const cover = { ambient: true, floor: { dark: [200, 40, 40] as [number, number, number], light: [220, 60, 60] as [number, number, number] }, luma: 0.3 };

beforeEach(() => {
  localStorage.clear();
  document.head.innerHTML = '<meta name="theme-color" content="#101412" />';
  document.documentElement.removeAttribute("style");
  document.body.removeAttribute("style");
  setPageControls(true);
  resetPageTone();
});

it("follows the theme on html, body and theme-color, and remembers it for the next start", () => {
  expect(shown()).toEqual(all("#101412"));
  setPageTheme("light", false); expect(shown()).toEqual(all("#f6f8f4")); expect(cachedPageTheme()).toBe("light");
  setPageTheme("system", true); expect(shown()).toEqual(all("#f6f8f4"));
  setPageTheme("system", false); expect(shown()).toEqual(all("#101412")); expect(cachedPageTheme()).toBe("system");
});

it("takes the bottom colour of Now Playing, follows the song and the theme, and returns on close", () => {
  setPageTheme("light", false);
  setNowPlayingPage(cover); const first = pageColour("light", cover); expect(shown()).toEqual(all(first));
  expect(first).not.toBe("#f6f8f4");
  setNowPlayingPage({ ...cover, floor: { dark: [0, 0, 200], light: [40, 40, 220] } }); expect(meta()).not.toBe(first);
  setNowPlayingPage(cover); setPageTheme("dark", false); expect(shown()).toEqual(all(pageColour("dark", cover)));
  setNowPlayingPage(null); expect(shown()).toEqual(all("#101412"));
});

it("stays close to the base in the dark theme, and ignores the cover on a black background", () => {
  const dark = pageColour("dark", cover);
  [1, 3, 5].forEach((i, c) => expect(Math.abs(parseInt(dark.slice(i, i + 2), 16) - [16, 20, 18][c]!)).toBeLessThan(10));
  expect(pageColour("dark", { ...cover, ambient: false })).toBe("#101412");
  expect(pageColour("light", { ...cover, ambient: false })).toBe("#fafbf8");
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
    document.head.innerHTML = '<meta name="theme-color" content="#101412" />';
    if (value) localStorage.setItem(PAGE_THEME_KEY, value); else localStorage.clear();
    new Function(script)();
    return [document.documentElement.style.backgroundColor, meta()];
  };
  expect(boot(null)).toEqual(["", "#101412"]);
  expect(boot("dark")).toEqual(["", "#101412"]);
  expect(boot("light")).toEqual([rgb("#f6f8f4"), "#f6f8f4"]);
  expect(boot("system")).toEqual(["", "#101412"]);
  matches.mockReturnValue({ matches: true });
  expect(boot("system")).toEqual([rgb("#f6f8f4"), "#f6f8f4"]);
  vi.unstubAllGlobals();
});

it("lifts the veil for a dark cover only, so its colour shows and white text keeps its contrast on a bright one", () => {
  expect(darkBackdropVeil(0.9)).toEqual({ opacity: 0.5, top: 0.45, bottom: 0.85 });
  const dark = darkBackdropVeil(0.03);
  expect(dark.opacity).toBeGreaterThan(0.7);
  expect(dark.bottom).toBeLessThan(0.65);
  expect(darkBackdropVeil(0.15).opacity).toBeLessThan(dark.opacity);
});
