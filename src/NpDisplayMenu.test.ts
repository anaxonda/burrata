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
  for (const name of ["Presets", "Background", "Cover", "Beat", "Layout"]) expect(q(`section[aria-label="${name}"]`)).toBeTruthy();
  expect(byText("More settings…")).toBeTruthy();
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

it("hides the grid and record rows when they do not apply, and side-by-side on narrow windows", async () => {
  setup({ canSideBySide: false }); await tick();
  expect(document.querySelector('[aria-label="Record label"]')).toBeNull();
  expect(document.querySelector('[aria-label="Grid placement"]')).toBeNull();
  expect(document.body.textContent).not.toContain("Lyrics side by side");
  expect(document.body.textContent).toContain("Keep a slim seek bar");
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

it("More settings and the optional party entry close the menu after acting", async () => {
  const h = setup({ activeId: null, partyScreen: { label: "Party screen", onOpen: () => h.onParty() } }); await tick();
  expect(document.body.textContent).toContain("Custom");
  byText("More settings…").click(); expect(h.onMoreSettings).toHaveBeenCalled(); expect(h.onClose).toHaveBeenCalled();
  byText("Party screen").click(); expect(h.onParty).toHaveBeenCalled();
});

it("puts auto-hide and the slim seek bar in the Layout group and applies them live", async () => {
  const onHideControls = vi.fn();
  const h = setup({ hideControls: true, onHideControls }); await tick();
  const layout = q('section[aria-label="Layout"]');
  const hide = [...layout.querySelectorAll<HTMLInputElement>("label")].find(l => /Hide controls when idle/.test(l.textContent ?? ""))!.querySelector("input")!;
  expect(hide.checked).toBe(true);
  hide.click(); expect(onHideControls).toHaveBeenCalledWith(false);
  const slim = [...layout.querySelectorAll("label")].find(l => /slim seek bar/.test(l.textContent ?? ""))!.querySelector("input")!;
  slim.click(); expect(h.onChange).toHaveBeenCalledWith({ slimKeep: false });
});

it("says what Pulse and Ring follow, or that there is no beat info, instead of doing nothing silently", async () => {
  const on = vi.fn();
  setup({ config: { ...DEFAULT_NP_DISPLAY, ring: "subtle" }, beatInfo: { kind: "none" }, onEnableLiveBpm: on }); await tick();
  expect(q(".dm-beatinfo").textContent).toMatch(/No beat info for this track yet/);
  byText("Turn on live tempo").click(); expect(on).toHaveBeenCalled();
});
it("beat status variants and hidden when both effects are off", async () => {
  setup({ config: { ...DEFAULT_NP_DISPLAY, pulse: "strong" }, beatInfo: { kind: "analyzing" } }); await tick();
  expect(q(".dm-beatinfo").textContent).toMatch(/Analyzing/);
  cleanup?.(); document.body.innerHTML = "";
  setup({ beatInfo: { kind: "none" } }); await tick();
  expect(document.querySelector(".dm-beatinfo")).toBeNull();
  cleanup?.(); document.body.innerHTML = "";
  setup({ config: { ...DEFAULT_NP_DISPLAY, ring: "strong" }, beatInfo: { kind: "tempo", bpm: 83 } }); await tick();
  expect(q(".dm-beatinfo").textContent).toMatch(/83 BPM.*approximate/);
});

it("Visual delay slider spans -2 s to +2 s in 10 ms steps and applies live", async () => {
  const onLatency = vi.fn();
  setup({ latencyMs: 1800, onLatency }); await tick();
  const range = q("#dm-visual-delay") as HTMLInputElement;
  expect([range.min, range.max, range.step]).toEqual(["-2000", "2000", "10"]);
  expect(q('label[for="dm-visual-delay"]').textContent).toMatch(/\+1\.80 s/);
  range.value = "1500"; range.dispatchEvent(new Event("input", { bubbles: true }));
  expect(onLatency).toHaveBeenCalledWith(1500);
  byText("Reset").click(); expect(onLatency).toHaveBeenCalledWith(0);
});

it("says when the beat grid comes from this stream's own analysis", async () => {
  setup({ config: { ...DEFAULT_NP_DISPLAY, ring: "subtle" }, beatInfo: { kind: "grid", origin: "stream" } }); await tick();
  expect(q(".dm-beatinfo").textContent).toContain("Analysed beat grid (from this stream)");
});

it("Spin speed appears only for the Record cover, applies live and is part of the config", async () => {
  const h = setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record" } }); await tick();
  const spin = group("Spin speed");
  expect([...spin.querySelectorAll("button")].map(b => b.textContent)).toEqual(["−", "Still", "33⅓ rpm", "One turn per bar", "One turn per beat", "+"]);
  byText("One turn per bar", spin).click();
  expect(h.onChange).toHaveBeenCalledWith({ spinSpeed: "bar" });
  cleanup?.(); document.body.innerHTML = "";
  setup({ config: DEFAULT_NP_DISPLAY }); await tick();
  expect(document.querySelector('[aria-label="Spin speed"]')).toBeNull();
});

it("wraps spin speed arrows past the step buttons with one radio tab stop", async () => {
  const h = setup({ config: { ...DEFAULT_NP_DISPLAY, style: "record", spinSpeed: "still" } });
  await tick();
  const radios = [...group("Spin speed").querySelectorAll<HTMLButtonElement>('[role="radio"]')];
  expect(radios.map(button => button.tabIndex)).toEqual([0, -1, -1, -1]);
  radios[0].focus();
  for (const [key, index, spinSpeed] of [["ArrowLeft", 3, "beat"], ["ArrowDown", 0, "still"], ["ArrowRight", 1, "record"], ["ArrowUp", 0, "still"]] as const) {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    expect(document.activeElement).toBe(radios[index]);
    expect(h.onChange).toHaveBeenLastCalledWith({ spinSpeed });
  }
});
