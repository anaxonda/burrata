// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import { defaults, moveTab, readTabs, savePreference, tabKey, readSection, sectionKey } from "./lib/phone-navigation";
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

  it("reports focus coming in, so that a bar that slid away returns", async () => {
    const onFocusIn = vi.fn();
    const target = render({ active: "library", onSelect: vi.fn(), onFocusIn });
    await tick();
    target.querySelector<HTMLButtonElement>('[aria-label="Search"]')!.focus();
    expect(onFocusIn).toHaveBeenCalled();
  });

  it("marks the sheet tab current and shows the update badge", async () => {
    const target = render({ active: "settings", badge: true, onSelect: vi.fn() });
    await tick();
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("Settings");
    expect(target.querySelector(".phone-tab-badge")).not.toBeNull();
  });

  it("marks the chosen Playlists tab current and has no Home tab", async () => {
    const target = render({ active: "playlists", tabs: [...defaults, { id: "playlists", label: "Playlists" }], onSelect: vi.fn() });
    await tick();
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("Playlists");
    expect(target.querySelector('[aria-label="Home"]')).toBeNull();
  });
});

it("restores a reordered five-tab bar, tolerates a Settings tab, and rejects junk", () => {
  const stored = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (key: string) => stored.get(key), setItem: (key: string, value: string) => stored.set(key, value) });
  const tabs = [...defaults, { id: "queue", label: "Queue" }, { id: "history", label: "History" }];
  const moved = moveTab(tabs, 4, 3);
  savePreference(tabKey, JSON.stringify(moved));
  expect(readTabs().map(tab => tab.id)).toEqual(["library", "search", "settings", "history", "queue"]);
  savePreference(tabKey, JSON.stringify([{ id: "library" }, { id: "search" }, { id: "settings", label: "Settings" }]));
  expect(readTabs().map(tab => tab.id)).toEqual(["library", "search", "settings"]);
  savePreference(tabKey, JSON.stringify([...tabs, { id: "notes", label: "Notes" }]));
  expect(readTabs()).toHaveLength(5);
  savePreference(tabKey, "bad");
  expect(readTabs()).toEqual(defaults);
  savePreference(sectionKey, "notes");
  expect(readSection()).toBe("notes");
  savePreference(sectionKey, "unknown");
  expect(readSection()).toBe("playlists");
});
