// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import Harness from "./ListHeaderDockHarness.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import { headerDock } from "./lib/header-dock.svelte";

afterEach(() => { document.body.innerHTML = ""; vi.restoreAllMocks(); });

describe("ListHeader docking", () => {
  it("shows the search field in the app header slot on wide layouts, not in the page", async () => {
    vi.spyOn(phoneLayout, "isPhone").mockReturnValue(false);
    const instance = mount(Harness, { target: document.body, props: {} });
    await tick(); await tick();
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
