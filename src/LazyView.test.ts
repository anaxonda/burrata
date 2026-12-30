// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime for direct component mounting.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
// @ts-expect-error Use the browser store runtime with the Svelte test mount.
import { fromStore, writable } from "../node_modules/svelte/src/store/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
import LazyView from "./LazyView.svelte";
import LazyViewHarness from "./LazyViewHarness.svelte";

let component: ReturnType<typeof mount> | undefined;
afterEach(() => {
  if (component) unmount(component);
  component = undefined;
  document.body.innerHTML = "";
});

describe("LazyView", () => {
  async function until(predicate: () => boolean) {
    for (let pass = 0; pass < 20 && !predicate(); pass++) {
      await Promise.resolve();
      await new Promise(resolve => setTimeout(resolve, 0));
      await tick();
    }
  }
  it("shows loading and renders the resolved view with props", async () => {
    let resolve!: (component: typeof import("./LazyView.fixture.svelte").default) => void;
    const loader = vi.fn(() => new Promise<typeof import("./LazyView.fixture.svelte").default>(done => { resolve = done; }));
    component = mount(LazyView, { target: document.body, props: { loader, componentProps: { title: "Loaded view" }, label: "settings" } });

    await until(() => typeof resolve === "function");
    expect(document.body.textContent).toContain("Loading settings");
    resolve((await import("./LazyView.fixture.svelte")).default);
    await until(() => document.body.textContent?.includes("Loaded view") === true);
    expect(document.body.textContent).toContain("Loaded view");
  });

  it("does not re-evaluate stable props when only volatileProps change", async () => {
    const readTitle = vi.fn(() => "Stable title");
    const playback = writable(0);
    const current = fromStore(playback);
    component = mount(LazyView, { target: document.body, props: {
      loader: () => import("./LazyView.fixture.svelte").then(module => module.default), label: "artist",
      componentProps: { title: "Stable", readTitle },
      get volatileProps() { return { playingTrack: current.current }; },
    } });
    await until(() => document.body.textContent?.includes("Stable title") === true);
    const calls = readTitle.mock.calls.length;
    const paragraph = document.body.querySelector("p");
    playback.set(1);
    await until(() => false);
    expect(readTitle.mock.calls.length).toBe(calls);
    expect(document.body.querySelector("p")).toBe(paragraph);
  });

  it("keeps the loading message hidden for inline panels without hiding retry", async () => {
    const loader = vi.fn().mockRejectedValue(new Error("chunk unavailable"));
    component = mount(LazyView, { target: document.body, props: { loader, hidePending: true } });
    expect(document.querySelector<HTMLElement>(".lazy-view-status")?.hidden).toBe(true);
    await until(() => Boolean(document.querySelector(".page-error button")));
    expect(document.querySelector(".page-error button")?.closest("[hidden]")).toBeNull();
  });

  it("offers retry after a failed load", async () => {
    const loader = vi.fn()
      .mockRejectedValueOnce(new Error("chunk unavailable"))
      .mockImplementationOnce(() => import("./LazyView.fixture.svelte").then(module => module.default));
    component = mount(LazyView, { target: document.body, props: { loader, componentProps: { title: "Retry loaded" }, label: "backup" } });
    await until(() => Boolean(document.body.querySelector(".page-error button")));

    const retry = document.body.querySelector<HTMLButtonElement>("button");
    expect(retry?.textContent).toBe("Retry");
    retry?.click();
    await until(() => document.body.textContent?.includes("Retry loaded") === true);
    expect(document.body.textContent).toContain("Retry loaded");
    expect(loader).toHaveBeenCalledTimes(2);
  });

  it("reports a render exception and remounts the failed artist view on Retry", async () => {
    const error = new RangeError("fixture render error");
    const diagnostics = vi.spyOn(console, "error").mockImplementation(() => {});
    const loader = vi.fn(() => import("./LazyView.fixture.svelte").then(module => module.default));
    const readTitle = vi.fn().mockImplementationOnce(() => { throw error; }).mockReturnValue("Artist recovered");
    try {
      component = mount(LazyView, { target: document.body, props: {
        loader, label: "artist", renderErrorLabel: "Couldn't display this artist",
        componentProps: { title: "Artist", readTitle },
      } });
      await until(() => Boolean(document.body.querySelector('[role="alert"] button')));
      const alert = document.body.querySelector('[role="alert"]')!;
      expect(alert.textContent).toContain("Couldn't display this artist.");
      expect(alert.textContent).not.toContain(error.message);
      expect(diagnostics).toHaveBeenCalledWith("[view-render:artist]", error);
      alert.querySelector("button")!.click();
      await until(() => document.body.textContent?.includes("Artist recovered") === true);
      expect(document.body.textContent).toContain("Artist recovered");
      expect(document.body.querySelector('[role="alert"]')).toBeNull();
      expect(loader).toHaveBeenCalledTimes(1);
    } finally {
      diagnostics.mockRestore();
    }
  });

  it("keeps the loaded child instance when parent props and an inline loader change", async () => {
    component = mount(LazyViewHarness, { target: document.body });
    await until(() => document.body.textContent?.includes("Before update") === true);
    document.body.querySelectorAll<HTMLButtonElement>("button")[1]?.click();
    await tick();
    expect(document.body.textContent).toContain("Child clicks: 1");

    document.body.querySelectorAll<HTMLButtonElement>("button")[0]?.click();
    await tick();
    await tick();
    expect(document.body.textContent).toContain("After update");
    expect(document.body.textContent).toContain("Child clicks: 1");
    expect(document.querySelector('[data-testid="load-count"]')?.textContent).toBe("1");
  });
});
