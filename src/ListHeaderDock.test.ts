// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import Harness from "./ListHeaderDockHarness.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import { headerDock } from "./lib/header-dock.svelte";

/** Scroll the page's list (a scroller beside the bar): the bar docks once it is scrolled, and returns at the top. */
function scrollList(top: number) {
  const scroller = document.querySelector<HTMLElement>('[data-testid="scroller"]')!;
  Object.defineProperty(scroller, "scrollTop", { configurable: true, value: top });
  scroller.dispatchEvent(new Event("scroll"));
}
const fire = (visible: boolean) => scrollList(visible ? 0 : 120);
afterEach(() => { document.body.innerHTML = ""; vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe("ListHeader docking", () => {
  it("keeps the search field in the page until its natural position scrolls out of view, then docks it; scrolling back returns it", async () => {
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { callback(0); return 0; });
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(Harness, { target: document.body, props: {} });
    await tick(); await tick();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="slot"] input')).toBeNull();
    fire(false); await tick(); await tick();
    expect(document.querySelector('[data-testid="slot"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).toBeNull();
    fire(true); await tick(); await tick();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="slot"] input')).toBeNull();
    unmount(instance);
    await tick();
    expect(headerDock.content).toBeNull();
  });
  it("docks into the header slot when scrolled away (unmount releases)", async () => {
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { callback(0); return 0; });
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(Harness, { target: document.body, props: {} });
    await tick(); await tick();
    fire(false); await tick(); await tick();
    expect(document.querySelector('[data-testid="slot"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).toBeNull();
    unmount(instance);
    await tick();
    expect(headerDock.content).toBeNull();
  });
  it("renders in the page on a phone (its own row with Back first)", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(true);
    const instance = mount(Harness, { target: document.body, props: {} });
    await tick(); await tick();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="slot"] input')).toBeNull();
    unmount(instance);
  });
  it("renders in place when there is no header slot", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(Harness, { target: document.body, props: { host: false } });
    await tick(); await tick();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).not.toBeNull();
    unmount(instance);
  });
});

it("defers both moves while editing or tabbing to a filter control", async () => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { callback(0); return 0; });
  vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
  const instance = mount(Harness, { target: document.body, props: {} });
  try {
    await tick(); await tick();
    for (const visible of [false, true]) {
      const input = document.querySelector<HTMLInputElement>("input[type=search]")!;
      input.focus();
      input.value = "sample";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.setSelectionRange(1, 4, "backward");
      fire(visible); await tick(); await tick();
      expect(document.activeElement).toBe(input);
      expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([1, 4, "backward"]);
      const clear = document.querySelector<HTMLButtonElement>(".filter-clear")!;
      clear.focus(); await tick(); await tick();
      expect(document.activeElement).toBe(clear);
      clear.blur(); await tick(); await tick();
      expect(document.querySelector(visible ? '[data-testid="page"] input' : '[data-testid="slot"] input')).toBeTruthy();
    }
  } finally { await unmount(instance); }
});
