// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
// @ts-expect-error Exercise parent prop updates with Svelte's reactive proxy.
import { proxy } from "../node_modules/svelte/src/internal/client/proxy.js";
import NpTimingMenu from "./NpTimingMenu.svelte";
import { findSettings } from "./lib/settings-search";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); document.body.innerHTML = ""; });
function setup(over: Record<string, unknown> = {}) {
  const h = { onChange: vi.fn(), onApplyPreset: vi.fn(), onSavePreset: vi.fn(), onRenamePreset: vi.fn(), onDeletePreset: vi.fn(), onMoreSettings: vi.fn(), onClose: vi.fn(), onParty: vi.fn() };
  const instance = mount(NpTimingMenu, { target: document.body, props: { ...h, outputDelay: { record: null, ...over }, ...over } });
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

it("no longer holds the layout toggles (they live in the Display menu)", async () => {
  setup(); await tick();
  expect(document.body.textContent).not.toMatch(/Hide controls when idle|slim seek bar/i);
  expect(document.querySelector('input[type="checkbox"]')).toBeNull();
});

it("says what Pulse and Ring follow, or that there is no beat info, instead of doing nothing silently", async () => {
  const on = vi.fn();
  setup({ beatInfo: { kind: "off" }, onEnableBeatDetection: on }); await tick();
  expect(q(".dm-beatinfo").textContent).toMatch(/Beat detection is off/);
  byText("Turn on").click(); expect(on).toHaveBeenCalled();
});
it("beat status variants and hidden without beat views", async () => {
  setup({ beatInfo: { kind: "analyzing" } }); await tick();
  expect(q(".dm-beatinfo").textContent).toMatch(/Analyzing/);
  cleanup?.(); document.body.innerHTML = "";
  setup({ beatInfo: null }); await tick();
  expect(document.querySelector(".dm-beatinfo")).toBeNull();
  cleanup?.(); document.body.innerHTML = "";
  setup({ beatInfo: { kind: "tempo", bpm: 83 } }); await tick();
  expect(q(".dm-beatinfo").textContent).toMatch(/83 BPM.*approximate/);
});

it("offers to turn beat detection on wherever tapping needs it, and names a tapped beat", async () => {
  const on = vi.fn();
  setup({ onTapBeat: vi.fn(), tapBeatNote: "Turn on beat detection first.", beatInfo: { kind: "off" }, onEnableBeatDetection: on }); await tick();
  byText("Turn on").click(); expect(on).toHaveBeenCalled();
  cleanup?.(); document.body.innerHTML = "";
  setup({ beatInfo: { kind: "tapped" } }); await tick();
  expect(q(".dm-beatinfo").textContent).toContain("Following the beat you tapped");
});

it("adjusts the speaker in 100 and 10 ms steps without a slider", async () => {
  const onLatency = vi.fn(), onReset = vi.fn();
  setup({ latencyMs: 1800, onLatency, onReset }); await tick();
  expect(document.querySelector("input[type=range]")).toBeNull();
  expect(q(".timing-value").textContent).toBe("+1.80 s");
  for (const label of ["−0.1","−0.01","+0.01","+0.1"]) byText(label).click();
  expect(onLatency.mock.calls).toEqual([[1700],[1790],[1810],[1900]]);
  byText("Reset").click(); expect(onReset).toHaveBeenCalledOnce();
});

it.each([
  ["speaker", false], ["speaker", true], ["lyrics", false], ["lyrics", true],
] as const)("cancels an unfinished %s edit on target change (immediate blur %s)", async (kind, blur) => {
  const record = proxy({ deviceKey: "speakers", label: "Speakers", manualAdjustMs: 0 });
  const lyrics = proxy({ target: "song-a", line: "First cue", seconds: 0, setSeconds: vi.fn(), tap: vi.fn() });
  const onLatency = vi.fn();
  setup({ record, onLatency, lyrics }); await tick();
  const section = q(kind === "speaker" ? ".od > section" : ".lyrics-timing");
  section.querySelector<HTMLButtonElement>(".timing-value")!.click(); await tick();
  const input = section.querySelector("input")!;
  input.value = "0.75";
  if (kind === "speaker") record.deviceKey = "headphones";
  else lyrics.target = "song-b";
  if (blur) input.blur();
  await tick();
  expect(section.querySelector("input")).toBeNull();
  expect(onLatency).not.toHaveBeenCalled();
  expect(lyrics.setSeconds).not.toHaveBeenCalled();
});

it("accepts decimal and millisecond entries, clamps, and keeps the menu open on Escape", async () => {
  const onLatency = vi.fn(), h = setup({ onLatency }); await tick();
  expect(document.querySelector(".timing-reset")).toBeNull();
  async function enter(text: string, key = "Enter") {
    q(".timing-value").click(); await tick();
    const input = q(".timing-stepper input") as HTMLInputElement;
    input.value = text;
    if (key === "blur") { input.focus(); input.blur(); }
    else input.dispatchEvent(new KeyboardEvent("keydown", {key, bubbles:true, cancelable:true}));
    await tick();
    expect(document.querySelector(".timing-stepper input")).toBeNull();
  }
  await enter("0.25"); await enter("-0,3", "blur"); await enter("+120 ms"); await enter("120ms");
  await enter("3"); expect(q(".timing-adjust small").textContent).toContain("Limited");
  await enter("-3000ms"); await enter("1", "Escape"); await enter("2oops");
  expect(h.onClose).not.toHaveBeenCalled();
  expect(onLatency.mock.calls).toEqual([[250],[-300],[120],[120],[2000],[-2000]]);
  expect(q(".timing-value").textContent).toBe("0.00 s");
});

it.each(["Fix a late speaker", "Measure exactly", "Measure with the music", "Beat latency offset", "Visual delay", "Speaker delay", "This song's beat", "Tapping", "Test sound"])("finds %s in Settings", query => {
  expect(findSettings(query, true).some(row => row.target === "output-delay")).toBe(true);
});

it("says when the beat grid comes from this stream's own analysis", async () => {
  setup({ beatInfo: { kind: "grid", origin: "stream" } }); await tick();
  expect(q(".dm-beatinfo").textContent).toContain("Analysed beat grid (from this stream)");
});

it("shows the playing beat first in the live timing status", async () => {
  setup({ beatInfo: { kind: "live", bpm: 73 }, pair: { bpm: 73, other: 146 } });
  await tick();
  expect(q(".dm-beatinfo").textContent).toContain("Following the live tempo (73 / 146 BPM).");
});

it("keeps lyrics and song beat available without speaker controls", async () => {
  setup({ showSpeaker: false, onOpenLyrics: vi.fn(), onTapBeat: vi.fn() });
  await tick();
  expect([...document.querySelectorAll(".dm h3")].map(h => h.textContent)).toEqual(["Lyrics timing only this song", "Beat only this song"]);
  expect(byText("Open lyrics")).toBeTruthy();
  expect(q(".lyrics-timing .info-content").textContent).toContain("Moves the lyrics of this song, on every speaker");
  expect(document.querySelector(".timing-stepper")).toBeNull();
});

it("keeps removing only the tap separate from detecting the beat again", async () => {
  const run = vi.fn(), remove = vi.fn();
  setup({ onTapBeat: vi.fn(), onRemoveBeat: remove, detect: { run, status: "No steady beat found" } });
  await tick();
  byText("Detect again").click();
  expect(run).toHaveBeenCalledOnce();
  expect(remove).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain("No steady beat found");
  byText("Remove beat correction").click();
  expect(remove).toHaveBeenCalledOnce();
});
