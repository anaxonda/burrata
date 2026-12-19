// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, unmount, flushSync } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import EntityCard from "./EntityCard.svelte";
import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";

let instance: ReturnType<typeof mount> | undefined;
afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; gridCardPrefs.detailed = false; });
const render = (props: Record<string, unknown>) => { instance = mount(EntityCard, { target: document.body, props: { title: "Aurora Vale", onOpen: () => {}, ...props } }); flushSync(); };

it("grid: quiet card with title, subtitle and one muted line; click opens, play and menu sit on the cover", () => {
  const onOpen = vi.fn(), onPlay = vi.fn(), onmenu = vi.fn();
  render({ subtitle: "Sweden", meta: "3 albums", detail: "3 albums · Spotify · Saved artist", sourceBadge: "Spotify", onOpen, onPlay, onmenu });
  const card = document.querySelector(".entity-card")!;
  expect(card.querySelector(".ec-title strong")?.textContent).toBe("Aurora Vale");
  expect(card.querySelector(".ec-sub")?.textContent).toBe("Sweden");
  expect(card.querySelector(".ec-meta")?.textContent).toBe("3 albums");
  expect(card.querySelector(".ec-badge")?.textContent).toBe("Spotify");
  card.querySelector<HTMLElement>(".ec-cover")!.click();
  expect(onOpen).toHaveBeenCalledTimes(1);
  card.querySelector<HTMLButtonElement>(".ec-play")!.click();
  expect(onPlay).toHaveBeenCalledTimes(1);
  expect(onOpen).toHaveBeenCalledTimes(1);
  card.querySelector<HTMLButtonElement>(".ec-more")!.click();
  expect(onmenu).toHaveBeenCalledWith(expect.objectContaining({ rect: expect.anything() }));
  card.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 20 }));
  expect(onmenu).toHaveBeenLastCalledWith({ x: 10, y: 20, rect: null });
});

it("grid: Detailed cards swaps the meta line for the verbose text; no buttons when there is no play or menu", () => {
  gridCardPrefs.detailed = true;
  render({ meta: "3 albums", detail: "3 albums · Spotify" });
  expect(document.querySelector(".ec-meta")?.textContent).toBe("3 albums · Spotify");
  expect(document.querySelector(".ec-play, .ec-more")).toBeNull();
});

it("list: renders the shared ListRow with the same title, subtitle and menu", () => {
  const onOpen = vi.fn(), onmenu = vi.fn();
  render({ layout: "list", subtitle: "Sweden", meta: "3 albums", onOpen, onmenu, menuLabel: "More for Aurora" });
  expect(document.querySelector(".ec-list .phone-row-title")?.textContent).toBe("Aurora Vale");
  expect(document.querySelector(".ec-list .phone-row-subtext")?.textContent).toBe("Sweden · 3 albums");
  document.querySelector<HTMLButtonElement>(".phone-row-main")!.click();
  expect(onOpen).toHaveBeenCalled();
  document.querySelector<HTMLButtonElement>('[aria-label="More for Aurora"]')!.click();
  expect(onmenu).toHaveBeenCalled();
});

/** A finger tap: touch pointerdown, pointerup, then the click the browser synthesises. */
function tap(element: Element) {
  const pointer = (type: string) => { const event = new Event(type, { bubbles: true, cancelable: true }); Object.assign(event, { pointerType: "touch", pointerId: 7, clientX: 20, clientY: 20 }); element.dispatchEvent(event); };
  pointer("pointerdown"); pointer("pointerup");
  element.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, clientX: 20, clientY: 20 }));
}

it.each(["grid", "list"] as const)("a touch tap opens the item in %s layout, with and without a menu (long-press handler present)", layout => {
  for (const withMenu of [false, true]) {
    const onOpen = vi.fn();
    render({ layout, onOpen, onmenu: withMenu ? vi.fn() : undefined });
    tap(document.querySelector(".ec-title, .phone-row-main")!);
    expect(onOpen).toHaveBeenCalledTimes(1);
    if (layout === "grid") { tap(document.querySelector(".ec-cover")!); expect(onOpen).toHaveBeenCalledTimes(2); }
    unmount(instance!); instance = undefined; document.body.innerHTML = "";
  }
});
