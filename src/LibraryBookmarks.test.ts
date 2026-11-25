// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount, tick } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import LibraryBookmarks from "./LibraryBookmarks.svelte";
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; });
const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(resolve => setTimeout(resolve, 0)); await tick(); } };

it("lists bookmarks grouped by track, filters through the backend and plays from a position", async () => {
  const track = { id: "t1", title: "Long Mix", artist: "A, B, C & D", provider: "youtube", providerId: "x" };
  const items = [
    { id: "b2", sourceKey: "k", recordingId: "t1", track, positionSeconds: 125, name: "Peak", note: "Best part", createdAt: "", updatedAt: "" },
    { id: "b1", sourceKey: "k", recordingId: "t1", track, positionSeconds: 5, name: "Intro", note: "", createdAt: "", updatedAt: "" },
  ];
  const call = vi.fn(async () => ({ items, total: 2 }));
  const onQuery = vi.fn(), onPlayBookmark = vi.fn();
  instance = mount(LibraryBookmarks, { target: document.body, props: { call, query: "peak", onQuery, onPlayBookmark } });
  await settle();
  expect(call).toHaveBeenCalledWith("list_all_track_bookmarks", { query: "peak", limit: 200, offset: 0 });
  expect(document.querySelectorAll(".bookmark-group")).toHaveLength(1);
  expect(document.querySelector(".bookmark-group header span")?.textContent).toBe("A, B +2 more");
  const rows = [...document.querySelectorAll<HTMLButtonElement>(".bookmark-row")];
  expect(rows.map(row => row.querySelector(".bookmark-time")?.textContent)).toEqual(["0:05", "2:05"]);
  expect(rows[1]!.textContent).toContain("Best part");
  rows[1]!.click();
  expect(onPlayBookmark).toHaveBeenCalledWith(items[0]);
  const filter = document.querySelector<HTMLInputElement>('[aria-label="Filter bookmarks"]')!;
  filter.value = "intro"; filter.dispatchEvent(new Event("input", { bubbles: true }));
  expect(onQuery).toHaveBeenCalledWith("intro");
});
