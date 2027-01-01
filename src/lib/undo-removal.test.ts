// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { confirmDeletion } from "./confirm-deletion";
import { commitRemoval, isRemoved, removeWithUndo, undoRemoval, undoState, UNDO_MS } from "./undo-removal.svelte";

afterEach(() => { undoRemoval(); vi.useRealTimers(); });

it("deletes only after the notice has passed, and hides the item meanwhile", async () => {
  vi.useFakeTimers();
  const commit = vi.fn();
  removeWithUndo({ key: "note:a", message: "Deleted note.", commit });
  expect(isRemoved("note:a")).toBe(true);
  expect(commit).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(UNDO_MS);
  expect(commit).toHaveBeenCalledOnce();
  expect(isRemoved("note:a")).toBe(false);
});

it("keeps the item on Undo and finishes the earlier removal when another starts", async () => {
  vi.useFakeTimers();
  const first = vi.fn(), second = vi.fn();
  removeWithUndo({ key: "a", message: "", commit: first });
  removeWithUndo({ key: "b", message: "", commit: second });
  expect(first).toHaveBeenCalledOnce();
  undoRemoval();
  await vi.advanceTimersByTimeAsync(UNDO_MS * 2);
  expect(second).not.toHaveBeenCalled();
  expect(undoState.current).toBeNull();
});

it("answers a remote server's second question only for the removal being committed", async () => {
  let answer: Promise<boolean> | undefined;
  removeWithUndo({ key: "n", message: "", tools: ["delete_note"], commit: () => { answer = confirmDeletion({ tool: "delete_note", preview: null }); } });
  await commitRemoval();
  await expect(answer).resolves.toBe(true);
  void confirmDeletion({ tool: "delete_note", preview: null });
  expect(document.querySelector("dialog h2")?.textContent).toBe("Delete this note?");
});
