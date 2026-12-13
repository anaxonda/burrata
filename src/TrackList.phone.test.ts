// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/phone.svelte", async (original) => ({ ...(await original<typeof import("./lib/phone.svelte")>()), isPhone: () => true }));
import TrackList from "./TrackList.svelte";

const tracks = [
  { id: "t1", provider: "fixture", providerId: "1", title: "Pale Blue Eyes", artist: "The Velvet Underground", album: "VU", durationSeconds: 200 },
  { id: "t2", provider: "fixture", providerId: "2", title: "Candy Says", artist: "The Velvet Underground", album: "VU", durationSeconds: 200 },
];
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(TrackList, { target, props: { tracks, presentation: "playlist", ...props } as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("phone track rows are a single play target", () => {
  it("the artist and album names are plain text, never links that open another page", async () => {
    const onArtist = vi.fn(), onAlbum = vi.fn();
    const target = render({ onPlay: vi.fn(), onArtist, onAlbum });
    await tick();
    expect(target.querySelector(".artist-link, .album-link")).toBeNull();
    expect(target.textContent).toContain("The Velvet Underground");
    expect(target.textContent).toContain("VU");
    expect(onArtist).not.toHaveBeenCalled();
    expect(onAlbum).not.toHaveBeenCalled();
  });

  it("a tap anywhere on the row (not only the title) starts that track on the first tap", async () => {
    const onPlay = vi.fn();
    const target = render({ onPlay, onAlbum: vi.fn() });
    await tick();
    const row = target.querySelector<HTMLElement>("li[data-track-index='0']")!;
    row.querySelector<HTMLElement>(".track-subtitle")!.click();
    expect(onPlay).toHaveBeenCalledTimes(1);
    expect(onPlay.mock.calls[0]![0]).toEqual(tracks[0]);
    // Controls inside the row keep their own action: the actions button does not also play.
    row.querySelector<HTMLElement>("button.row-more, button.more-trigger")?.click();
    expect(onPlay).toHaveBeenCalledTimes(1);
  });
});
