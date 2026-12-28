// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime for the DOM fixture.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the Svelte runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import GuestSettings from "./GuestSettings.svelte";

const store = new Map<string, string>();
beforeEach(() => vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), clear: () => store.clear() }));
let cleanup = () => {};
afterEach(() => { cleanup(); document.body.innerHTML = ""; store.clear(); vi.unstubAllGlobals(); });

it("offers only theme, animations, device name and looking up words in lyrics and keeps them in this browser", async () => {
  const onTheme = vi.fn();
  const instance = mount(GuestSettings, { target: document.body, props: { theme: "system", onTheme } });
  cleanup = () => { void unmount(instance); };
  await tick();
  expect(document.querySelectorAll("select, input").length).toBe(4);
  // Dictionaries of the host are not a guest's to add or remove.
  const lookup = document.querySelector<HTMLInputElement>('[aria-label="Look up words in lyrics"]')!;
  expect(lookup.checked).toBe(false);
  lookup.click(); await tick();
  expect(localStorage.getItem("burrata.lyrics-lookup.v1")).toBe("1");
  expect(document.querySelector('[aria-label="Click or tap in lyrics"]')).not.toBeNull();
  expect(document.querySelector('[aria-label="Dictionary to download"]')).toBeNull();
  expect(document.querySelectorAll("button[aria-label^='Remove the']").length).toBe(0);
  lookup.click(); await tick();
  const select = document.querySelector<HTMLSelectElement>("select")!;
  select.value = "light";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  expect(onTheme).toHaveBeenCalledWith("light");
  document.querySelector<HTMLInputElement>('[aria-label="Animations"]')!.click();
  expect(localStorage.getItem("burrata.animations.v1")).toBe("0");
  document.querySelector<HTMLInputElement>('[aria-label="Animations"]')!.click();
  const name = document.querySelector<HTMLInputElement>('[aria-label="Device name"]')!;
  name.value = "Kitchen iPad";
  name.dispatchEvent(new Event("input", { bubbles: true }));
  name.dispatchEvent(new Event("change", { bubbles: true }));
  expect(localStorage.getItem("burrata.guest.deviceName")).toBe("Kitchen iPad");
});
