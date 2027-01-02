// @vitest-environment jsdom
// @ts-expect-error Node types are not part of the app config.
import { readdirSync, readFileSync } from "node:fs";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// @ts-expect-error Use Svelte's browser runtime for the DOM fixture.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Match the Svelte runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AppearanceSettings from "./AppearanceSettings.svelte";
import { DEFAULT_PRINT_THEME } from "./lib/print-theme";
import { ANIMATIONS_KEY, animationPrefs } from "./lib/animation-prefs.svelte";
import { playPageMotion, prefersReducedMotion, touchPageMotionEnabled } from "./lib/phone-motion";
import { reducedMotionPref } from "./lib/reduced-motion.svelte";
import { findSettings } from "./lib/settings-search";

const store = new Map<string, string>();
const root = document.documentElement;
beforeEach(() => {
  vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) });
  // A touch phone whose system does not reduce motion.
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(pointer: coarse)", media: query, addEventListener() {}, removeEventListener() {} }));
});
afterEach(() => { store.clear(); animationPrefs.reload(); document.body.innerHTML = ""; vi.unstubAllGlobals(); });

const files = (readdirSync("src", { recursive: true }) as string[]).map(name => name.replaceAll("\\", "/")).filter(name => !/__|\.test\./.test(name));
const source = (name: string) => (readFileSync(`src/${name}`, "utf8") as string).replaceAll("\r\n", "\n");
const css = source("animations-off.css").replace(/\/\*[\s\S]*?\*\//g, "");
const stopped = css.slice(0, css.indexOf("{")).split(/,\n/).map(selector => selector.trim());

it("is on by default; off marks the page, is kept on this device and counts as reduced motion", async () => {
  const instance = mount(AppearanceSettings, {
    target: document.body,
    props: { hostTools: true, theme: "system", onTheme: vi.fn(), printTheme: DEFAULT_PRINT_THEME, onPrintTheme: vi.fn() },
  });
  await tick();
  const input = document.querySelector<HTMLInputElement>("#animations-setting")!;
  const page = document.createElement("main"), animate = vi.fn();
  Object.assign(page, { animate });
  expect(input.checked).toBe(true);
  expect(prefersReducedMotion()).toBe(false);
  expect(playPageMotion(page, "push")).toBe(true);
  animate.mockClear();

  input.click(); await tick();
  expect(store.get(ANIMATIONS_KEY)).toBe("0");
  expect(root.classList.contains("animations-off")).toBe(true);
  expect(prefersReducedMotion()).toBe(true);
  expect(touchPageMotionEnabled()).toBe(false);
  expect(playPageMotion(page, "push")).toBe(false);
  expect(animate).not.toHaveBeenCalled();
  // Visualisations have their own options and keep following the system only.
  expect(reducedMotionPref.value).toBe(false);

  animationPrefs.reload();
  expect(input.checked).toBe(false);
  input.click(); await tick();
  expect(root.classList.contains("animations-off")).toBe(false);
  expect(prefersReducedMotion()).toBe(false);
  void unmount(instance);
});

it("is found by settings search", () => {
  for (const query of ["animation", "animations", "motion", "reduce motion"]) {
    expect(findSettings(query, false, true)).toContainEqual(expect.objectContaining({ label: "Animations", target: "animations-setting", category: "general" }));
  }
});

it("stops interface movement but not visualisations or loading indicators", () => {
  root.classList.add("animations-off");
  const plain = stopped.filter(selector => !selector.includes("::"));
  const stops = (html: string) => {
    document.body.innerHTML = html;
    const elements = document.body.querySelectorAll("*"), element = elements[elements.length - 1]!;
    return plain.some(selector => element.matches(selector));
  };
  for (const name of ["phone-sheet", "action-menu", "player-panel-host", "phone-tabs", "np-slim-keep", "artwork-stage", "eq-bar", "bgs"]) expect(stops(`<div class="${name}"></div>`), name).toBe(true);
  expect(root.matches(plain[0]!)).toBe(true);
  for (const name of ["np-backdrop-crop", "buffering-spinner-arc", "play-button-loading-ring", "stream-analysis-spinner", "spinner", "busy", "row-play buffering"]) expect(stops(`<div class="${name}"></div>`), name).toBe(false);
  expect(stops('<div class="bv"><div class="bv-glow"></div></div>')).toBe(false);
  expect(stops('<div class="slim-loading"><i></i></div>')).toBe(false);
  root.classList.remove("animations-off");
  expect(stops('<div class="phone-sheet"></div>')).toBe(false);
});

it("decides for every endless animation whether it keeps running", () => {
  // A new loading indicator must be added to animations-off.css, or it freezes into something that looks finished.
  const styles = (name: string) => { const text = source(name).replace(/\/\*[\s\S]*?\*\//g, ""); return name.endsWith(".css") ? text : text.slice(text.lastIndexOf("<style")); };
  const endless = files.filter(name => /\.(svelte|css)$/.test(name)).flatMap(name => styles(name).split("}")
    .filter(rule => /animation: ?[^;]*infinite/.test(rule)).map(rule => rule.slice(0, rule.lastIndexOf("{")).trim()));
  expect(endless.length).toBeGreaterThan(6);
  expect(source("player.css")).toMatch(/html\.animations-off[^{]*\.play-button\.fading[^{]*\{ opacity:\.55; \}/);
  // The fading play button stays dimmed instead (player.css).
  const deliberatelyStopped = /\.eq-bar|table-playback-state|play-button\.fading/;
  const kept = [...css.matchAll(/:not\(([^)]*)\)/g)].flatMap(match => match[1]!.split(",").map(name => name.trim()));
  for (const selector of endless) expect(deliberatelyStopped.test(selector) || kept.some(name => selector.includes(name)), selector).toBe(true);
});

it("lets nothing wait for a CSS animation, and has one place that asks the system", () => {
  const code = files.filter(name => /\.(svelte|ts)$/.test(name));
  expect(code.filter(name => /animationend|transitionend/.test(source(name)))).toEqual([]);
  expect(code.filter(name => /matchMedia\??\.?\(["'`]\(prefers-reduced-motion/.test(source(name))).sort()).toEqual(["lib/phone-motion.ts", "lib/reduced-motion.svelte.ts"]);
});

it("loads the rules and the stored choice before the page is drawn", () => {
  const main = source("main.ts");
  expect(main).toContain('import "./animations-off.css"');
  expect(main).toContain('from "./lib/animation-prefs.svelte"');
  expect(source("App.svelte")).toContain("<AppearanceSettings {hostTools}");
  expect(source("AppearanceSettings.svelte")).toContain("<AnimationSetting />");
});
