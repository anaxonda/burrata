// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount, createRawSnippet } from "../node_modules/svelte/src/index-client.js";
import ListHeader from "./ListHeader.svelte";
import * as phoneLayout from "./lib/phone.svelte";
import { TRACK_ACTIONS, PRIMARY_ACTIONS, OVERFLOW_ACTIONS } from "./lib/track-actions";
import SelectionBar from "./SelectionBar.svelte";

const options = createRawSnippet(() => ({ render: () => `<label>Sort<select aria-label="Sort tracks"><option>Title</option></select></label>` }));

describe("ListHeader", () => {
  for (const [name, phone] of [["412 px phone", true], ["1280 px wide", false]] as const) {
    it(`renders Search in <list> and one options button, sheet/popover without the query (${name})`, async () => {
      vi.spyOn(phoneLayout, "isPhone").mockReturnValue(phone);
      const instance = mount(ListHeader, { target: document.body, props: { listName: "Tracks", options } });
      const input = document.querySelector<HTMLInputElement>('input[type="search"]')!;
      expect(input.placeholder).toBe("Search in Tracks");
      const button = document.querySelector<HTMLButtonElement>('button[aria-label="Sort and filter"]')!;
      button.click();
      await tick();
      const panel = document.querySelector(phone ? "dialog.phone-sheet" : ".list-header-popover")!;
      expect(panel.querySelector('select[aria-label="Sort tracks"]')).not.toBeNull();
      expect(panel.querySelector('input[type="search"]')).toBeNull();
      void unmount(instance);
      document.body.innerHTML = "";
      vi.restoreAllMocks();
    });
  }
});

describe("shared action list", () => {
  it("bar shows exactly the supplied primary actions in the shared order", () => {
    const actions = Object.fromEntries(TRACK_ACTIONS.map(a => [a.id, () => {}]));
    const instance = mount(SelectionBar, { target: document.body, props: { count: 2, actions, onCancel: () => {} } });
    const labels = [...document.querySelectorAll(".selection-bar button.selection-action")].map(b => b.getAttribute("aria-label") ?? b.textContent?.trim());
    const expected = [...PRIMARY_ACTIONS.map(id => TRACK_ACTIONS.find(a => a.id === id)!.label), "More selection actions", "Cancel"];
    expect(labels).toEqual(expected);
    expect(OVERFLOW_ACTIONS.length).toBeGreaterThan(0);
    void unmount(instance);
    document.body.innerHTML = "";
  });
});

import { readFileSync, readdirSync } from "node:fs";
describe("every list uses the shared header", () => {
  const dir = new URL(".", import.meta.url).pathname;
  it("no list renders the old ListFilter field", () => {
    for (const file of readdirSync(dir).filter(name => name.endsWith(".svelte") && name !== "ListFilter.svelte")) {
      expect(readFileSync(dir + file, "utf8"), file).not.toContain("<ListFilter");
    }
  });
  it.each(["LibraryBrowser", "AlbumDetailView", "ArtistPage", "SearchPanel", "PlaybackQueuePanel", "DirectoryBrowser", "RadioView", "App", "LibraryComposers", "ClassicalWorks"])("%s renders ListHeader", name => {
    expect(readFileSync(`${dir}${name}.svelte`, "utf8")).toContain("<ListHeader");
  });
});
