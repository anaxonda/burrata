// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import NpTimingMenu from "./NpTimingMenu.svelte";
import { DEFAULT_NP_DISPLAY } from "./lib/np-display";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); document.body.innerHTML = ""; });
function setup(over: Record<string, unknown> = {}) {
  const h = { onChange: vi.fn(), onApplyPreset: vi.fn(), onSavePreset: vi.fn(), onRenamePreset: vi.fn(), onDeletePreset: vi.fn(), onMoreSettings: vi.fn(), onClose: vi.fn(), onParty: vi.fn() };
  const instance = mount(NpTimingMenu, { target: document.body, props: { config: DEFAULT_NP_DISPLAY, ...h, ...over } });
  cleanup = () => unmount(instance);
  return h;
}
const q = (sel: string) => document.querySelector<HTMLElement>(sel)!;
const byText = (text: string, scope: ParentNode = document) => [...scope.querySelectorAll<HTMLElement>("button")].find(b => b.textContent?.trim() === text)!;

it("More settings and the optional party entry close the menu after acting", async () => {
  const h = setup({ partyScreen: { label: "Party screen", onOpen: () => h.onParty() } }); await tick();
  byText("More settings…").click(); expect(h.onMoreSettings).toHaveBeenCalled(); expect(h.onClose).toHaveBeenCalled();
  byText("Party screen").click(); expect(h.onParty).toHaveBeenCalled();
});

it("puts auto-hide and the slim seek bar in the Controls group and applies them live", async () => {
  const onHideControls = vi.fn();
  const h = setup({ hideControls: true, onHideControls }); await tick();
  const layout = q('section[aria-label="Controls"]');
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


it("timing sheet toggles are left-aligned rows", async () => {
  setup({ onHideControls: vi.fn() }); await tick();
  const rows = document.querySelectorAll<HTMLElement>(".dm-check");
  expect(rows.length).toBe(2);
  for (const row of rows) expect(row.querySelector("input")!.nextElementSibling!.tagName).toBe("SPAN");
});
