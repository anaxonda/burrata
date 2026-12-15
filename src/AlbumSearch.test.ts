// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AlbumSearch from "./AlbumSearch.svelte";
import type { AlbumSearchPage } from "./lib/artist-types";

it("submits the shared search field explicitly and shows loading", async () => {
  let resolve!: (page: AlbumSearchPage) => void;
  const search = vi.fn(() => new Promise<AlbumSearchPage>(done => { resolve = done; }));
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(AlbumSearch, { target, props: { search } });
  try {
    await tick();
    const form = target.querySelector<HTMLFormElement>("form.sticky-toolbar")!;
    const banner = target.querySelector("header")!;
    expect(banner.compareDocumentPosition(form) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const field = form.querySelector<HTMLInputElement>('[data-testid="list-header"] input')!;
    const submit = form.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    field.value = "  Fixture Album  ";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(search).not.toHaveBeenCalled();

    form.dispatchEvent(new Event("submit", { cancelable: true, bubbles: true }));
    await tick();
    expect(search).toHaveBeenCalledExactlyOnceWith("Fixture Album", 1);
    expect(submit.disabled).toBe(true);
    expect(submit.textContent).toBe("Searching…");

    resolve({ items: [], warnings: [] });
    await vi.waitFor(() => {
      expect(submit.disabled).toBe(false);
      expect(target.textContent).toContain("No albums found.");
    });
  } finally {
    await unmount(instance);
    target.remove();
  }
});
