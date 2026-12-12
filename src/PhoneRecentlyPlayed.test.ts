// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PhoneRecentlyPlayed from "./PhoneRecentlyPlayed.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(PhoneRecentlyPlayed, { target, props: props as never });
  cleanup = () => unmount(instance);
  return target;
}
const track = (id: string) => ({ id, title: `Title ${id}`, artist: `Artist ${id}` });

describe("PhoneRecentlyPlayed", () => {
  it("lists recent tracks, plays the tapped one and offers See all", async () => {
    const onPlay = vi.fn(), onSeeAll = vi.fn();
    const target = render({ tracks: [track("a"), track("b")], onPlay, onSeeAll });
    await tick();
    expect(target.querySelectorAll(".phone-recent-card")).toHaveLength(2);
    target.querySelectorAll<HTMLButtonElement>(".phone-recent-card")[1]!.click();
    expect(onPlay).toHaveBeenCalledWith(expect.objectContaining({ id: "b" }), 1);
    target.querySelector<HTMLButtonElement>(".phone-recent-all")!.click();
    expect(onSeeAll).toHaveBeenCalled();
  });
  it("renders nothing without history", async () => {
    const target = render({ tracks: [], onPlay: vi.fn(), onSeeAll: vi.fn() });
    await tick();
    expect(target.querySelector(".phone-recent")).toBeNull();
  });
});

it("resumes the paused track even before history arrives", async () => {
  const play = vi.fn();
  const target = render({ tracks: [], resume: { track: track("a"), at: "1:23", play }, onPlay: vi.fn(), onSeeAll: vi.fn() });
  await tick();
  target.querySelector<HTMLButtonElement>('[aria-label="Continue Title a at 1:23"]')!.click();
  expect(play).toHaveBeenCalledOnce();
});
