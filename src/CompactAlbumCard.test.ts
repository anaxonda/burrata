// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import CompactAlbumCard from "./CompactAlbumCard.svelte";
import source from "./CompactAlbumCard.svelte?raw";
import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";

let cleanup: (() => void) | undefined;
beforeEach(() => {
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) });
  gridCardPrefs.size = "medium"; gridCardPrefs.detailed = false;
});
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(CompactAlbumCard, { target, props: { title: "Night Drive", artist: "Aurora Vale", artwork: [], layout: "grid", expanded: false, actions: { play: () => {}, open: () => {} }, tracks: () => {}, onPlay: () => {}, onTracks: () => {}, ...props } as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("quiet grid card", () => {
  it("has no button row: play and more live on the cover, the title opens, one muted year line", async () => {
    const onPlay = vi.fn(), onTitle = vi.fn();
    const target = render({ onPlay, onTitle, quietMeta: "1990", sourceBadge: "Spotify" });
    await tick();
    expect(target.querySelector(".album-actions .primary, .album-actions .release-more")).toBeNull();
    target.querySelector<HTMLButtonElement>(".cover-play")!.click();
    expect(onPlay).toHaveBeenCalledOnce();
    expect(target.querySelector(".cover-more")?.getAttribute("aria-label")).toBe("More actions for Night Drive");
    expect(target.querySelector(".quiet-meta")?.textContent).toBe("1990");
    expect(target.querySelector(".source-badge")?.textContent).toBe("Spotify");
    target.querySelector<HTMLButtonElement>(".album-title")!.click();
    expect(onTitle).toHaveBeenCalledOnce();
    target.querySelector<HTMLElement>(".card-cover")!.click();
    expect(onTitle).toHaveBeenCalledTimes(2);
  });
  it.each(["grid", "list"])("omits empty menus in %s layout", async layout => {
    const target = render({ layout, actions: {} });
    await tick();
    expect(target.querySelector(".release-more")).toBeNull();
    target.querySelector("article")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }));
    await tick();
    expect(document.querySelector("dialog")).toBeNull();
  });
  it("Detailed cards restores the verbose line without the button row", async () => {
    gridCardPrefs.detailed = true;
    const target = render({ quietMeta: "1990" });
    await tick();
    expect(target.querySelector(".quiet-meta")).toBeNull();
    expect(target.querySelector(".album-actions .primary")).toBeNull();
  });
  it.each(["list", "grid"])("keeps controls separate from the phone %s card target", async layout => {
    const onPlay = vi.fn(), onTitle = vi.fn(), onArtist = vi.fn(), onTracks = vi.fn();
    const target = render({ layout, openArea: "card", onTitle, onArtist, onPlay, onTracks });
    await tick();
    expect(target.querySelector("button button")).toBeNull();
    for (const selector of [".album-artist", ".primary, .cover-play", ".secondary", ".release-more"]) {
      target.querySelector<HTMLButtonElement>(selector)!.click();
    }
    await tick();
    expect(onPlay).toHaveBeenCalledOnce();
    expect(onArtist).toHaveBeenCalledOnce();
    expect(onTracks).toHaveBeenCalledOnce();
    expect(document.querySelector("dialog.album-menu")).not.toBeNull();
    expect(onTitle).not.toHaveBeenCalled();
    target.querySelector<HTMLElement>(".album-copy")!.click();
    expect(onTitle).toHaveBeenCalledOnce();
  });
  it("shows the named preview on quiet grid cards with its own expanded state", async () => {
    const onTitle = vi.fn(), onTracks = vi.fn();
    const target = render({ tracksLabel: "Preview tracks", onTitle, onTracks });
    await tick();
    const button = target.querySelector<HTMLButtonElement>(".album-actions .secondary")!;
    expect(button.textContent).toBe("Preview tracks");
    expect(button.closest(".quiet-actions")).toBeNull();
    expect(button.getAttribute("aria-expanded")).toBe("false");
    expect(target.querySelector(`#${button.getAttribute("aria-controls")}`)).not.toBeNull();
    button.click();
    expect(onTracks).toHaveBeenCalledOnce();
    expect(onTitle).not.toHaveBeenCalled();
  });
  it("the list layout keeps its buttons", async () => {
    const target = render({ layout: "list" });
    await tick();
    expect(target.querySelector(".album-actions .primary")).not.toBeNull();
  });
  it("styles: no frame, artist underline on hover only, actions on hover/focus", () => {
    expect(source).toMatch(/\.quiet \{ padding:0; border-color:transparent; background:transparent; \}/);
    expect(source).toMatch(/\.quiet \.album-artist, \.quiet button\.album-artist \{ text-decoration:none; \}/);
    expect(source).toMatch(/\.quiet button\.album-artist:hover \{ text-decoration:underline; \}/);
    expect(source).toMatch(/\.quiet:hover :is\(\.cover-play, \.cover-more\), \.quiet:focus-within/);
  });
  it("size and detailed prefs persist and drive the column minimum", () => {
    gridCardPrefs.size = "large"; gridCardPrefs.detailed = true;
    expect(gridCardPrefs.minWidth).toBe(250);
    expect(localStorage.getItem("burrata.grid-card-size.v1")).toBe("large");
    expect(localStorage.getItem("burrata.grid-card-detailed.v1")).toBe("1");
  });
});
