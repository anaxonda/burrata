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
