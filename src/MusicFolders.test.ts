// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount, flushSync } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const supported = new Set<string>();
vi.mock("./lib/api", () => ({ supports: (command: string) => supported.has(command) }));
vi.mock("./lib/android-folder", () => ({
  androidFolderPickerAvailable: () => (globalThis as { __saf?: boolean }).__saf === true,
  grantAndroidMusicFolder: vi.fn(async () => ({ rootId: "saf:f1", label: "Music" })),
}));
import MusicFolders from "./MusicFolders.svelte";
import { grantAndroidMusicFolder } from "./lib/android-folder";

let instance: ReturnType<typeof mount> | undefined;
import { answerConfirm } from "./lib/confirm.svelte";
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; supported.clear(); (globalThis as { __saf?: boolean }).__saf = false; });
const settle = async () => { for (let i = 0; i < 6; i++) { await tick(); await Promise.resolve(); } };

it("lists one set of roots, adds with the desktop picker and removes", async () => {
  supported.add("choose_directory_browser_root");
  let roots = [{ id: "r1", name: "Music", path: "/home/u/Music" }];
  const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    if (command === "list_directory_browser_roots") return roots;
    if (command === "choose_directory_browser_root") return { path: "/mnt/more" };
    if (command === "add_directory_browser_root") { roots = [...roots, { id: "r2", name: "more", path: String(args?.path) }]; return roots[1]; }
    if (command === "remove_directory_browser_root") { roots = roots.filter(r => r.id !== args?.rootId); return null; }
    return null;
  });
  const onChange = vi.fn();
  instance = mount(MusicFolders, { target: document.body, props: { call, onChange } });
  await settle();
  expect(document.querySelectorAll('[aria-label="Music folders"] li')).toHaveLength(1);
  [...document.querySelectorAll("button")].find(b => b.textContent?.includes("Add music folder"))!.click();
  await settle();
  expect(call).toHaveBeenCalledWith("add_directory_browser_root", { path: "/mnt/more" });
  expect(document.querySelectorAll('[aria-label="Music folders"] li')).toHaveLength(2);
  document.querySelector<HTMLButtonElement>('[aria-label="Remove Music"]')!.click();
  await settle();
  expect(call).not.toHaveBeenCalledWith("remove_directory_browser_root", expect.anything());
  answerConfirm(true);
  await settle();
  expect(document.querySelectorAll('[aria-label="Music folders"] li')).toHaveLength(1);
  expect(onChange).toHaveBeenCalledTimes(2);
});

it("uses the Android folder grant when there is no desktop picker", async () => {
  (globalThis as { __saf?: boolean }).__saf = true;
  const call = vi.fn(async () => [{ id: "saf:f1", name: "Music", kind: "saf" }]);
  instance = mount(MusicFolders, { target: document.body, props: { call } });
  await settle();
  expect(document.body.textContent).not.toContain("/");
  [...document.querySelectorAll("button")].find(b => b.textContent?.includes("Add music folder"))!.click();
  await settle();
  expect(grantAndroidMusicFolder).toHaveBeenCalled();
});

it("offers a typed path on a headless host and an empty-state hint", async () => {
  supported.add("add_directory_browser_root");
  const call = vi.fn(async (command: string) => (command === "list_directory_browser_roots" ? [] : null));
  instance = mount(MusicFolders, { target: document.body, props: { call } });
  await settle();
  expect(document.body.textContent).toContain("No music folders yet");
  expect(document.querySelector('input[aria-label="Music folder path"]')).not.toBeNull();
});
