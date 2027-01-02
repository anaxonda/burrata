// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../../node_modules/svelte/src/index-client.js"));
import UndoNotice from "../UndoNotice.svelte";
import { confirmDeletion } from "./confirm-deletion";
import { commitRemoval, isRemoved, removeWithUndo, undoRemoval, undoState, UNDO_MS } from "./undo-removal.svelte";

afterEach(() => { undoRemoval(); vi.useRealTimers(); });

it("deletes only after the notice has passed, and hides the item meanwhile", async () => {
  vi.useFakeTimers();
  const commit = vi.fn();
  removeWithUndo({ key: "note:a", message: "Deleted note.", name: "the note", commit });
  expect(isRemoved("note:a")).toBe(true);
  expect(commit).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(UNDO_MS);
  expect(commit).toHaveBeenCalledOnce();
  expect(isRemoved("note:a")).toBe(false);
});

it("keeps the item on Undo and finishes the earlier removal when another starts", async () => {
  vi.useFakeTimers();
  const first = vi.fn(), second = vi.fn();
  removeWithUndo({ key: "a", message: "", name: "a", commit: first });
  removeWithUndo({ key: "b", message: "", name: "b", commit: second });
  expect(first).toHaveBeenCalledOnce();
  undoRemoval();
  await vi.advanceTimersByTimeAsync(UNDO_MS * 2);
  expect(second).not.toHaveBeenCalled();
  expect(undoState.current).toBeNull();
});

const ask = (collectionId: string) => confirmDeletion({ tool: "delete_collection", args: { collectionId }, preview: null });
const questions = () => document.querySelectorAll("dialog.confirm-deletion").length;

it("answers a remote server's second question only for the exact item, and once", async () => {
  let mine: Promise<boolean> | undefined, again: Promise<boolean> | undefined;
  let release!: () => void;
  removeWithUndo({ key: "playlist:one", message: "", name: "One", approval: { tools: ["delete_collection"], target: "one" },
    commit: () => new Promise<void>(resolve => { release = resolve; }) });
  const committing = commitRemoval();
  // Another playlist deleted with the same tool meanwhile is still asked about.
  void ask("two");
  expect(questions()).toBe(1);
  mine = ask("one");
  expect(questions()).toBe(1);
  await expect(mine).resolves.toBe(true);
  again = ask("one");
  expect(questions()).toBe(2);
  void again;
  release();
  await committing;
  document.body.innerHTML = "";
});

it("says that the item was kept when deleting it fails", async () => {
  const view = mount(UndoNotice, { target: document.body });
  removeWithUndo({ key: "p", message: "Removed.", name: "playlist “Road”", commit: () => Promise.reject(new Error("offline")) });
  await commitRemoval();
  await tick();
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Could not remove playlist “Road”. It was kept.");
  expect(isRemoved("p")).toBe(false);
  document.querySelector<HTMLButtonElement>('[aria-label="Dismiss notice"]')!.click();
  await tick();
  expect(document.querySelector('[role="alert"]')).toBeNull();
  await unmount(view);
});

it("keeps a delete pending while the app is in the background, and commits when the page is left", async () => {
  vi.useFakeTimers();
  const commit = vi.fn();
  removeWithUndo({ key: "bg", message: "", name: "bg", commit });
  vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
  document.dispatchEvent(new Event("visibilitychange"));
  expect(commit).not.toHaveBeenCalled();
  expect(isRemoved("bg")).toBe(true);
  await vi.advanceTimersByTimeAsync(UNDO_MS);
  expect(commit).toHaveBeenCalledOnce();
  const left = vi.fn();
  removeWithUndo({ key: "leave", message: "", name: "leave", commit: left });
  window.dispatchEvent(new Event("pagehide"));
  expect(left).toHaveBeenCalledOnce();
});
