// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { defaults, editTabs, readTabs, savePreference, tabKey, readSection, sectionKey } from "./lib/phone-navigation";
import PhoneTabs from "./PhoneTabs.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { vi.unstubAllGlobals(); cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(PhoneTabs, { target, props: props as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("PhoneTabs", () => {
  it("offers Library, Search and Settings (no Home) and reports the tapped tab", async () => {
    const onSelect = vi.fn();
    const target = render({ active: "library", onSelect });
    await tick();
    const labels = [...target.querySelectorAll("button")].map(button => button.getAttribute("aria-label"));
    expect(labels).toEqual(["Library", "Search", "Settings"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Search"]')!.click();
    expect(onSelect).toHaveBeenCalledWith("search");
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("Library");
  });

  it("marks the sheet tab current and shows the update badge", async () => {
    const target = render({ active: "settings", badge: true, onSelect: vi.fn() });
    await tick();
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("Settings");
    expect(target.querySelector(".phone-tab-badge")).not.toBeNull();
  });

  it("marks the pinned playlist current and has no Home tab", async () => {
    const target = render({ active: "playlist:123", tabs: [...defaults, { id: "playlist:123", label: "Playlists" }], onSelect: vi.fn() });
    await tick();
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("Playlists");
    expect(target.querySelector('[aria-label="Home"]')).toBeNull();
  });
});

it("restores a reordered five-tab bar and only removes pins", () => {
  const stored = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (key: string) => stored.get(key), setItem: (key: string, value: string) => stored.set(key, value) });
  const tabs = [...defaults, { id: "queue", label: "Queue" }, { id: "station:abc", label: "Local" }];
  const moved = editTabs(tabs, 4, -1);
  savePreference(tabKey, JSON.stringify(moved));
  expect(readTabs().map(tab => tab.id)).toEqual(["library", "search", "settings", "station:abc", "queue"]);
  expect(editTabs(moved, 0, 0)).toEqual(moved);
  expect(editTabs(moved, 3, 0)).toEqual(tabs.slice(0, 4));
  savePreference(tabKey, JSON.stringify([...tabs, { id: "history", label: "History" }]));
  expect(readTabs()).toEqual(defaults);
  savePreference(tabKey, "bad");
  expect(readTabs()).toEqual(defaults);
  savePreference(sectionKey, "notes");
  expect(readSection()).toBe("notes");
  savePreference(sectionKey, "unknown");
  expect(readSection()).toBe("playlists");
});
