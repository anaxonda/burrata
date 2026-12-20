// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import Harness from "./ListHeaderDockHarness.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import { headerDock } from "./lib/header-dock.svelte";

let fire: ((visible: boolean) => void) | null = null;
class FakeObserver {
  constructor(private cb: (entries: unknown[]) => void) { fire = visible => this.cb([{ isIntersecting: visible, boundingClientRect: { top: visible ? 100 : -50 }, rootBounds: { top: 0 }, intersectionRatio: visible ? 1 : 0 }]); }
  observe() {} disconnect() {} unobserve() {}
}
afterEach(() => { document.body.innerHTML = ""; vi.restoreAllMocks(); vi.unstubAllGlobals(); fire = null; });

describe("ListHeader docking", () => {
  it("keeps the search field in the page until its natural position scrolls out of view, then docks it; scrolling back returns it", async () => {
    vi.stubGlobal("IntersectionObserver", FakeObserver); vi.stubGlobal("scrollY", 120);
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(Harness, { target: document.body, props: {} });
    await tick(); await tick();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="slot"] input')).toBeNull();
    fire?.(false); await tick(); await tick();
    expect(document.querySelector('[data-testid="slot"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).toBeNull();
    fire?.(true); await tick(); await tick();
    expect(document.querySelector('[data-testid="page"] input[type="search"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="slot"] input')).toBeNull();
    unmount(instance);
    await tick();
    expect(headerDock.content).toBeNull();
  });
  it("docks into the header slot when scrolled away (unmount releases)", async () => {
    vi.stubGlobal("IntersectionObserver", FakeObserver); vi.stubGlobal("scrollY", 120);
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(Harness, { target: document.body, props: {} });
    await tick(); await tick();
    fire?.(false); await tick(); await tick();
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
