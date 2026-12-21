// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime for direct component mounting.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import CollectionActions from "./CollectionActions.svelte";

let component: ReturnType<typeof mount> | undefined;
afterEach(() => { if (component) unmount(component); component = undefined; document.body.innerHTML = ""; });

it("offers Pause, not Play, while the collection is what is playing", async () => {
  const play = vi.fn(), pause = vi.fn();
  component = mount(CollectionActions, { target: document.body, props: { name: "Mellow Mix", onPlay: play, onPause: pause } });
  await tick();
  expect(document.querySelector('[aria-label="Play Mellow Mix"]')).toBeNull();
  document.querySelector<HTMLButtonElement>('[aria-label="Pause Mellow Mix"]')!.click();
  expect(pause).toHaveBeenCalledTimes(1);
  expect(play).not.toHaveBeenCalled();
});

it("plays otherwise", async () => {
  const play = vi.fn();
  component = mount(CollectionActions, { target: document.body, props: { name: "Mellow Mix", onPlay: play } });
  await tick();
  document.querySelector<HTMLButtonElement>('[aria-label="Play Mellow Mix"]')!.click();
  expect(play).toHaveBeenCalledTimes(1);
});
