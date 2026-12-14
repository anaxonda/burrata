// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
let available = true;
vi.mock("./lib/android-folder", () => ({
  androidFolderPickerAvailable: () => available,
  grantAndroidMusicFolder: vi.fn(async () => ({ rootId: "saf:abc", label: "Playlists" })),
}));
import PlaylistFolderSetting from "./PlaylistFolderSetting.svelte";

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; available = true; });
const settle = async () => { for (let i = 0; i < 6; i++) { await tick(); await Promise.resolve(); } };
const call = vi.fn(async () => [{ id: "saf:abc", name: "Playlists" }]);

it("is hidden outside Android", async () => {
  available = false;
  instance = mount(PlaylistFolderSetting, { target: document.body, props: { call, folderId: "", onChange: vi.fn() } });
  await settle();
  expect(document.body.textContent?.trim()).toBe("");
});

it("chooses a folder through the grant and can stop copying", async () => {
  const onChange = vi.fn();
  instance = mount(PlaylistFolderSetting, { target: document.body, props: { call, folderId: "", onChange } });
  await settle();
  expect(document.body.textContent).toContain("Choose a folder to receive copies");
  [...document.querySelectorAll("button")].find(b => b.textContent?.includes("Choose playlist folder"))!.click();
  await settle();
  expect(onChange).toHaveBeenCalledWith("abc");
  await unmount(instance);
  const again = vi.fn();
  instance = mount(PlaylistFolderSetting, { target: document.body, props: { call, folderId: "abc", onChange: again } });
  await settle();
  expect(document.body.textContent).toContain("saved in Playlists");
  [...document.querySelectorAll("button")].find(b => b.textContent?.includes("Stop copying"))!.click();
  expect(again).toHaveBeenCalledWith("");
});
