// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { flushSync, mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import SelectionBar from "./SelectionBar.svelte";

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); document.body.replaceChildren(); });

describe("a selection bar too narrow for its tiles", () => {
  it("moves trailing actions into More until the row fits", async () => {
    vi.stubGlobal("ResizeObserver", class {
      constructor(private callback: () => void) {}
      observe() { this.callback(); }
      disconnect() {}
    });
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(276);
    // Each tile is 58px wide.
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.querySelectorAll("button").length * 58;
    });
    const run = () => {};
    const target = document.body.appendChild(document.createElement("div"));
    const component = mount(SelectionBar, { target, props: { count: 1, compact: true, actions: { play: run, next: run, queue: run, playlist: run, download: run } } });
    flushSync();
    await vi.waitFor(() => expect([...target.querySelectorAll(".selection-actions button")].map(button => button.textContent?.trim()))
      .toEqual(["Play", "Next", "Queue", "More"]));
    unmount(component);
  });
});
