// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount, tick } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const callMock = vi.fn();
vi.mock("./lib/api", () => ({ call: (...args: unknown[]) => callMock(...args) }));
import LibraryNotes from "./LibraryNotes.svelte";
import { commitRemoval, undoRemoval } from "./lib/undo-removal.svelte";
import { OPEN_NOTE_EDITOR } from "./lib/note-editor";

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; callMock.mockReset(); });
const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(resolve => setTimeout(resolve, 0)); await tick(); } };
const note = (id: string, targetKind: string, label: string, body: string) => ({ id, targetKind, targetKey: `key-${id}`, targetLabel: label, body, createdAt: "", updatedAt: "" });

it("lists notes with their level, filters through the backend, edits and deletes with Undo", async () => {
  const items = [note("n1", "track", "Marea — Fred again..", "**great** drop"), note("n2", "playlist", "Night drive", "for driving")];
  callMock.mockImplementation(async (command: string) => command === "notes_list" ? { notes: items, total: 2, nextCursor: null } : { deleted: true });
  const onQuery = vi.fn();
  instance = mount(LibraryNotes, { target: document.body, props: { query: "drop", onQuery } });
  await settle();
  expect(callMock).toHaveBeenCalledWith("notes_list", { args: { query: "drop", limit: 50 } });
  expect([...document.querySelectorAll(".library-notes .phone-row-title")].map(node => node.textContent)).toEqual(["Marea — Fred again..", "Night drive"]);
  expect([...document.querySelectorAll(".library-notes .phone-row-subtext")].map(node => node.textContent)).toEqual(["This track", "Playlist"]);
  expect(document.querySelector("li .note-body strong")?.textContent).toBe("great");

  [...document.querySelectorAll<HTMLButtonElement>('[role="group"][aria-label="Note type"] button')].find(b => b.textContent === "Albums")!.click();
  await settle();
  expect(callMock).toHaveBeenCalledWith("notes_list", { args: { kind: "album", query: "drop", limit: 50 } });

  const opened = vi.fn();
  window.addEventListener(OPEN_NOTE_EDITOR, opened);
  const act = async (name: string) => {
    document.querySelector<HTMLButtonElement>(".phone-row-menu")!.click(); await tick();
    [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(item => item.textContent?.trim() === name)!.click();
  };
  document.querySelector<HTMLButtonElement>(".phone-row-main")!.click();
  await act("Edit");
  expect(opened.mock.calls).toHaveLength(2);
  expect(opened.mock.calls[0]![0].detail.target).toMatchObject({ kind: "track", args: { targetKey: "key-n1" } });
  window.removeEventListener(OPEN_NOTE_EDITOR, opened);

  await act("Delete"); await tick();
  expect(document.querySelectorAll(".library-notes .phone-row")).toHaveLength(1);
  expect(callMock).not.toHaveBeenCalledWith("notes_delete", expect.anything());
  undoRemoval(); await tick();
  expect(document.querySelectorAll(".library-notes .phone-row")).toHaveLength(2);
  await act("Delete");
  await commitRemoval(); await settle();
  expect(callMock).toHaveBeenCalledWith("notes_delete", { args: { kind: "track", targetKey: "key-n1" } });
});

it("shows no count and no empty state while notes load or when loading fails", async () => {
  let fail!: (reason: Error) => void;
  callMock.mockImplementation(() => new Promise((_, reject) => { fail = reject; }));
  instance = mount(LibraryNotes, { target: document.body, props: { query: "", onQuery: vi.fn() } });
  await settle();
  expect(document.body.textContent).not.toContain("0 of 0");
  expect(document.body.textContent).not.toContain("No notes yet");
  fail(new Error("Server not reachable."));
  await settle();
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Server not reachable.");
  expect(document.body.textContent).not.toContain("0 of 0");
  expect(document.body.textContent).not.toContain("No notes yet");
});
