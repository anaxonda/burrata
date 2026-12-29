// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PlayerOverflowMenu from "./PlayerOverflowMenu.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); document.body.innerHTML = ""; });
function setup(overrides: Record<string, unknown> = {}) {
  const handlers = { shuffle: vi.fn(), info: vi.fn(), previous: vi.fn(), volume: vi.fn() };
  const props = {
    items: [
      { id: "shuffle", label: "Shuffle: off", icon: "⤨", pressed: false, keepOpen: true, onSelect: handlers.shuffle },
      { id: "previous", label: "Previous recording", onSelect: handlers.previous },
      { id: "info", label: "Track details", onSelect: handlers.info, disabled: false },
    ],
    volume: { value: 0.5, onInput: handlers.volume },
    ...overrides,
  };
  const instance = mount(PlayerOverflowMenu, { target: document.body, props });
  cleanup = () => unmount(instance);
  return handlers;
}
const trigger = () => document.querySelector<HTMLButtonElement>(".player-overflow-trigger")!;
const items = () => [...document.querySelectorAll<HTMLButtonElement>(".player-overflow-item")];

it("is a labelled, collapsed menu button until opened", async () => {
  setup(); await tick();
  expect(trigger().getAttribute("aria-label")).toBe("More playback controls");
  expect(trigger().getAttribute("aria-haspopup")).toBe("dialog");
  expect(trigger().getAttribute("aria-expanded")).toBe("false");
  expect(document.querySelector(".player-overflow-menu")).toBeNull();
});
it("lists the overflow controls and routes selections to the same handlers", async () => {
  const h = setup(); await tick();
  trigger().click(); await tick(); await tick();
  expect(trigger().getAttribute("aria-expanded")).toBe("true");
  expect(items().map(b => b.dataset.action)).toEqual(["shuffle", "previous", "info"]);
  expect(items()[0].getAttribute("aria-pressed")).toBe("false");
  items()[0].click(); await tick();
  expect(h.shuffle).toHaveBeenCalledOnce();
  expect(document.querySelector(".player-overflow-menu")).not.toBeNull(); // toggles keep the menu open
  items()[2].click(); await tick();
  expect(h.info).toHaveBeenCalledOnce();
  expect(document.querySelector(".player-overflow-menu")).toBeNull(); // actions close it
});
it("adjusts volume through the same callback", async () => {
  const h = setup(); await tick();
  trigger().click(); await tick();
  const slider = document.querySelector<HTMLInputElement>("input[aria-label=Volume]")!;
  expect(parseInt(getComputedStyle(slider).minHeight)).toBeGreaterThanOrEqual(24);
  slider.value = "0.25"; slider.dispatchEvent(new Event("input", { bubbles: true }));
  expect(h.volume).toHaveBeenCalledWith(0.25);
});
it("closes on Escape and returns focus to the trigger; arrows move between items", async () => {
  setup(); await tick();
  trigger().click(); await tick(); await tick();
  for (const item of items()) Object.defineProperty(item, "getClientRects", { value: () => [{ width: 100, height: 32 }] });
  items()[0].focus();
  items()[0].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  expect(document.activeElement).toBe(items()[1]);
  items()[1].dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await tick();
  expect(document.querySelector(".player-overflow-menu")).toBeNull();
  expect(document.activeElement).toBe(trigger());
});
it("closes when pointer goes outside", async () => {
  setup(); await tick();
  trigger().click(); await tick();
  document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  await tick();
  expect(document.querySelector(".player-overflow-menu")).toBeNull();
});
