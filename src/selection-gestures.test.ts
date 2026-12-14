// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const width = vi.hoisted(() => ({ phone: false }));
vi.mock("./lib/phone.svelte", async (original) => ({ ...(await original<typeof import("./lib/phone.svelte")>()), isPhone: () => width.phone }));
import TrackList from "./TrackList.svelte";
import { PRIMARY_ACTIONS, TRACK_ACTIONS } from "./lib/track-actions";

const tracks = ["a", "b", "c"].map((id, index) => ({ id, provider: "fixture", providerId: id, title: `Song ${id}`, artist: "Artist", album: "Album", durationSeconds: 100 + index }));
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.useRealTimers(); });
function render() {
  const target = document.createElement("div"); document.body.append(target);
  const props = { tracks, presentation: "playlist", onPlay: vi.fn(), onNext: vi.fn(), onQueue: vi.fn(), onFavorite: vi.fn(), onDownload: vi.fn(), onAddSelectedToPlaylist: vi.fn(), onSelectionAction: vi.fn(), selectionContext: "t" };
  const instance = mount(TrackList, { target, props: props as never });
  cleanup = () => unmount(instance);
  return target;
}
const row = (target: HTMLElement, index: number) => target.querySelector<HTMLElement>(`li[data-track-index='${index}']`)!;
const barLabels = (target: HTMLElement) => [...target.querySelectorAll<HTMLElement>(".selection-bar button.selection-action")].map(button => button.getAttribute("aria-label") ?? button.textContent?.trim());
const expectedPrimary = PRIMARY_ACTIONS.map(id => TRACK_ACTIONS.find(action => action.id === id)!.label);

for (const [name, phone] of [["1280 px", false], ["412 px", true]] as const) {
  describe(`selection gestures at ${name}`, () => {
    it("mouse: Ctrl+click enters selection and Shift+click selects a range; the bar shows the shared action set", async () => {
      width.phone = phone;
      const target = render(); await tick();
      row(target, 0).dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, ctrlKey: true })); await tick();
      expect(target.querySelector(".selection-bar")?.textContent).toContain("1 selected");
      row(target, 2).dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, shiftKey: true })); await tick();
      expect(target.querySelector(".selection-bar")?.textContent).toContain("3 selected");
      expect(barLabels(target)).toEqual([...expectedPrimary, "More selection actions", "Cancel"]);
      target.querySelector<HTMLButtonElement>(".cancel-selection")!.click(); await tick();
      expect(target.querySelector(".selection-bar")).toBeNull();
    });
  });
}

describe("touch long-press", () => {
  it("at 412 px enters selection with the compact bar and opens no menu; Cancel leaves", async () => {
    width.phone = true; vi.useFakeTimers();
    const target = render(); await tick();
    const down = new Event("pointerdown", { bubbles: true }) as Event & Record<string, unknown>;
    Object.assign(down, { pointerType: "touch", pointerId: 1, clientX: 10, clientY: 10 });
    row(target, 0).dispatchEvent(down); vi.advanceTimersByTime(700);
    const up = new Event("pointerup", { bubbles: true }) as Event & Record<string, unknown>;
    Object.assign(up, { pointerType: "touch", pointerId: 1, clientX: 10, clientY: 10 });
    row(target, 0).dispatchEvent(up); vi.advanceTimersByTime(500); await tick();
    expect(document.querySelector(".track-menu")).toBeNull();
    expect(target.querySelector(".selection-bar.compact")?.textContent).toContain("1 selected");
    expect(barLabels(target)).toEqual(expect.arrayContaining(expectedPrimary.filter(label => label !== "Download…")));
    target.querySelector<HTMLButtonElement>(".cancel-selection")!.click(); await tick();
    expect(target.querySelector(".selection-bar")).toBeNull();
  });
});
