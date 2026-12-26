// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import NpDisplayMenu from "./NpDisplayMenu.svelte";
import { BUILTIN_PRESETS, DEFAULT_NP_DISPLAY, type NpPreset } from "./lib/np-display";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); document.body.innerHTML = ""; });
function setup(over: Record<string, unknown> = {}) {
  const h = { onChange: vi.fn(), onApplyPreset: vi.fn(), onSavePreset: vi.fn(), onRenamePreset: vi.fn(), onDeletePreset: vi.fn(), onMoreSettings: vi.fn(), onClose: vi.fn(), onParty: vi.fn() };
  const mine: NpPreset = { id: "u1", name: "Night", config: { ...DEFAULT_NP_DISPLAY, background: "black" } };
  const instance = mount(NpDisplayMenu, { target: document.body, props: { config: DEFAULT_NP_DISPLAY, presets: [...BUILTIN_PRESETS, mine], activeId: "builtin:clean", ...h, ...over } });
  cleanup = () => unmount(instance);
  return h;
}
const q = (sel: string) => document.querySelector<HTMLElement>(sel)!;
const byText = (text: string, scope: ParentNode = document) => [...scope.querySelectorAll<HTMLElement>("button")].find(b => b.textContent?.trim() === text)!;
const group = (label: string) => q(`[role="radiogroup"][aria-label="${label}"]`);

it("shows the sections: presets, background, cover, beat, layout and a More settings link", async () => {
  setup(); await tick();
  expect([...document.querySelectorAll("h3")].map(h => h.textContent)).toEqual(["Presets", "Cover", "Background", "Beat effects", "Layout"]);
  for (const name of ["Presets", "Cover", "Background", "Beat effects", "Layout"]) expect(q(`section[aria-label="${name}"]`)).toBeTruthy();
  // Display items only: nothing about timing, controls, party or settings.
  for (const gone of ["More settings", "Party screen", "Output delay", "Fine adjustment", "Analyzing"]) expect(document.body.textContent).not.toContain(gone);
  expect(byText("Clean").getAttribute("aria-pressed")).toBe("true");
  expect(byText("Night").getAttribute("aria-pressed")).toBe("false");
});

it("applies changes live through onChange and reveals dependent rows", async () => {
  const h = setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record", grid: true, gridPlacement: "full" } }); await tick();
  expect(group("Record label")).toBeTruthy();
  expect(group("Grid position")).toBeTruthy();
  byText("Black", group("Background")).click(); expect(h.onChange).toHaveBeenLastCalledWith({ background: "black" });
  byText("Lively", group("Movement")).click(); expect(h.onChange).toHaveBeenLastCalledWith({ movement: "lively" });
  byText("Cover", group("Record label")).click(); expect(h.onChange).toHaveBeenLastCalledWith({ recordLabel: "cover" });
  byText("Strong", group("Ring")).click(); expect(h.onChange).toHaveBeenLastCalledWith({ ring: "strong" });
  byText("Across artwork", group("Grid placement")).click(); expect(h.onChange).toHaveBeenLastCalledWith({ gridPlacement: "across" });
  q('.dm-check input').click(); expect(h.onChange).toHaveBeenLastCalledWith({ sideBySide: true });
});

it("holds Hide controls when idle and Slim seek bar as the app's own switches in the Layout group", async () => {
  const onHideControls = vi.fn();
  const h = setup({ hideControls: true, onHideControls }); await tick();
  const layout = q('section[aria-label="Layout"]');
  const row = (text: RegExp) => [...layout.querySelectorAll("label")].find(l => text.test(l.textContent ?? ""))!.querySelector("input")!;
  const hide = row(/Hide controls when idle/);
  expect(hide.classList.contains("setting-switch")).toBe(true); expect(hide.getAttribute("role")).toBe("switch"); expect(hide.checked).toBe(true);
  hide.click(); expect(onHideControls).toHaveBeenCalledWith(false);
  row(/Slim seek bar/).click(); expect(h.onChange).toHaveBeenCalledWith({ slimKeep: false });
  for (const input of layout.querySelectorAll("input")) expect(input.classList.contains("setting-switch")).toBe(true);
});

it("hides the grid and record rows when they do not apply, and side-by-side on narrow windows", async () => {
  setup({ canSideBySide: false }); await tick();
  expect(document.querySelector('[aria-label="Record label"]')).toBeNull();
  expect(document.querySelector('[aria-label="Grid placement"]')).toBeNull();
  expect(document.body.textContent).not.toContain("Lyrics side by side");
});

it("applies a preset, saves the current look under a name, and only saved presets can be renamed or deleted", async () => {
  const h = setup(); await tick();
  byText("Record").click(); expect(h.onApplyPreset).toHaveBeenCalledWith("builtin:record");
  expect(byText("Delete")).toBeUndefined();
  byText("Save current as preset…").click(); await tick();
  const input = q('input[aria-label="Preset name"]') as HTMLInputElement;
  input.value = "  Evening "; input.dispatchEvent(new Event("input", { bubbles: true })); await tick();
  byText("Save").click(); expect(h.onSavePreset).toHaveBeenCalledWith("Evening");
});

it("renames and deletes the active saved preset", async () => {
  const h = setup({ activeId: "u1" }); await tick();
  byText("Delete").click(); expect(h.onDeletePreset).toHaveBeenCalledWith("u1");
  byText("Rename").click(); await tick();
  const input = q('input[aria-label="New preset name"]') as HTMLInputElement;
  expect(input.value).toBe("Night");
  input.value = "Late"; input.dispatchEvent(new Event("input", { bubbles: true })); await tick();
  byText("Rename").click(); expect(h.onRenamePreset).toHaveBeenCalledWith("u1", "Late");
});

it("Spin speed appears only for the Record cover, applies live and is part of the config", async () => {
  const h = setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record" } }); await tick();
  const spin = group("Spin speed");
  expect([...spin.querySelectorAll("button")].map(b => b.textContent)).toEqual(["Still", "33⅓ rpm", "Every 2 bars", "Every bar", "Every beat"]);
  byText("Every bar", spin).click();
  expect(h.onChange).toHaveBeenCalledWith({ spinSpeed: "bar" });
  cleanup?.(); document.body.innerHTML = "";
  setup({ config: DEFAULT_NP_DISPLAY }); await tick();
  expect(document.querySelector('[aria-label="Spin speed"]')).toBeNull();
});

it("wraps spin speed arrows around the choices with one radio tab stop", async () => {
  const h = setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record", spinSpeed: "still" } });
  await tick();
  const radios = [...group("Spin speed").querySelectorAll<HTMLButtonElement>('[role="radio"]')];
  expect(radios.map(button => button.tabIndex)).toEqual([0, -1, -1, -1, -1]);
  radios[0].focus();
  for (const [key, index, spinSpeed] of [["ArrowLeft", 4, "beat"], ["ArrowDown", 0, "still"], ["ArrowRight", 1, "record"], ["ArrowUp", 0, "still"]] as const) {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    expect(document.activeElement).toBe(radios[index]);
    expect(h.onChange).toHaveBeenLastCalledWith({ spinSpeed });
  }
});

it("every segmented radio group has one tab stop and arrow-key navigation", async () => {
  const h = setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record" } }); await tick();
  const cover = group("Cover");
  const radios = [...cover.querySelectorAll<HTMLButtonElement>('[role="radio"]')];
  expect(radios.map(button => button.tabIndex)).toEqual([-1, 0]);
  for (const g of document.querySelectorAll('[role="radiogroup"]')) {
    expect([...g.querySelectorAll<HTMLButtonElement>('[role="radio"]')].filter(b => b.tabIndex === 0)).toHaveLength(1);
  }
  radios[1].focus();
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  expect(document.activeElement).toBe(radios[0]);
  expect(h.onChange).toHaveBeenLastCalledWith({ style: "square" });
});

it("Show full artwork lives in the Display menu", async () => {
  const onShow = vi.fn();
  setup({ showFullArtwork: false, onShowFullArtworkChange: onShow }); await tick();
  const box = [...document.querySelectorAll("label")].find(l => /Show full artwork/.test(l.textContent ?? ""))!.querySelector("input")!;
  expect(box.checked).toBe(false);
  box.click(); expect(onShow).toHaveBeenCalledWith(true);
});

it("labels each group once: a heading names its first row, and the other names sit above their choices", async () => {
  setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record", grid: true, gridPlacement: "full" } }); await tick();
  const names = [...document.querySelectorAll("h3, .dm-label")].map(l => l.textContent?.trim());
  expect(names).toEqual(["Presets", "Cover", "Spin speed", "Record label", "Background", "Movement", "Tint player", "Beat effects", "Beat grid", "Grid placement", "Grid position", "Pulse", "Ring", "Layout"]);
  // The first row of a group is named by the heading; the radio group keeps its own name for screen readers.
  for (const name of ["Cover", "Background"]) expect(group(name).querySelector(".dm-label")).toBeNull();
});

it("shows a guest without beats only the choices that need no analysis", async () => {
  setup({ beats: false, beatOff: true, config: { ...DEFAULT_NP_DISPLAY, style: "record", spinSpeed: "beat", grid: true } }); await tick();
  for (const name of ["Background", "Cover", "Layout"]) expect(q(`section[aria-label="${name}"]`)).toBeTruthy();
  for (const gone of ["Presets", "Beat effects"]) expect(document.querySelector(`section[aria-label="${gone}"]`)).toBeNull();
  const spins = [...group("Spin speed").querySelectorAll("button")].map(b => b.textContent?.trim());
  expect(spins).toEqual(["Still", "33⅓ rpm"]);
  expect(byText("33⅓ rpm", group("Spin speed")).getAttribute("aria-checked")).toBe("true");
  // Never a pointer to settings this reader does not have.
  expect(document.body.textContent).not.toContain("Settings");
});
