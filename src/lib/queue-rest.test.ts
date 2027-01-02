import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { queueRest, type QueueHandle } from "./queue-rest";
import type { Track } from "./types";

const track = (id: string, entry = id) => ({ id, title: id, provenance: { remoteEntryId: entry } }) as unknown as Track;
const ids = (rows: readonly Track[]) => rows.map(row => row.id);
const pages: Record<string, { tracks: Track[]; nextCursor: string | null }> = {
  b: { tracks: [track("3"), track("2"), track("4")], nextCursor: "c" },
  c: { tracks: [track("6"), track("5")], nextCursor: null },
};
const byId = (rows: Track[]) => [...rows].sort((a, b) => a.id.localeCompare(b.id));
const following = (all: Track[], played: readonly Track[]) => all.filter(row => !ids(played).includes(row.id)).reverse();

/** A queue as the player holds it, with an entry per occurrence. */
function player(rows: string[], at = 0) {
  let made = 0;
  const entry = (id: string) => ({ id, entry: `e${made++}` });
  const self = { at, revision: 1, rows: rows.map(entry), state: "playing" as "playing" | "wait" | "replaced",
    changes: [] as (() => void)[], removals: 0, afterAppend: undefined as (() => void) | undefined,
    ids: () => self.rows.map(row => row.id),
    add(...songs: string[]) { self.rows.push(...songs.map(entry)); self.revision++; },
    change(state: "playing" | "wait" | "replaced") { self.state = state; self.changes.splice(0).forEach(done => done()); } };
  const view = () => ({ revision: self.revision, entries: self.rows.map(row => row.entry), ids: self.ids(), index: self.at });
  const handle: QueueHandle = { state: () => self.state, changed: () => new Promise<void>(done => self.changes.push(done)), view,
    append: async tracks => { self.add(...ids(tracks)); const made = view(); self.afterAppend?.(); self.afterAppend = undefined; return made; },
    remove: async (positions, revision) => {
      if (revision !== self.revision) return false;
      expect(positions).not.toContain(self.at);
      self.rows = self.rows.filter((_, index) => !positions.includes(index));
      self.revision++; self.removals++;
      return true;
    } };
  return Object.assign(self, { handle });
}
function run(queue: ReturnType<typeof player>, options: Partial<Parameters<typeof queueRest>[0]> = {}) {
  const nextPage = vi.fn(async (cursor: string) => pages[cursor]!);
  const queued = [track("1"), track("2")];
  const done = queueRest({ queued, loaded: queued, cursor: "b", nextPage, arrange: byId, queue: queue.handle,
    append: rows => queue.add(...ids(rows)), ...options });
  return { done, nextPage: (options.nextPage ?? nextPage) as typeof nextPage };
}

describe("the rest of a played list", () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  it("adds later pages in order, once each", async () => {
    const queue = player(["1", "2"]);
    const { done, nextPage } = run(queue);
    await done;
    expect(queue.ids()).toEqual(["1", "2", "3", "4", "5", "6"]);
    expect(nextPage.mock.calls).toEqual([["b"], ["c"]]);
  });
  it("shuffles everything not played, so a last page song can come next", async () => {
    const queue = player(["1", "2"]);
    await run(queue, { reorder: following }).done;
    expect(queue.ids()).toEqual(["1", "6", "5", "4", "3", "2"]);
    expect(queue.removals).toBe(1);
  });
  it("sorts what follows the current song across pages, keeping songs queued ahead", async () => {
    const queue = player(["2", "mine", "5"]);
    const queued = [track("2"), track("5")];
    const title = (all: Track[], played: readonly Track[]) => byId(all).slice(byId(all).findIndex(row => row.id === played[played.length - 1]!.id) + 1);
    await run(queue, { queued, loaded: queued, reorder: title, nextPage: vi.fn(async cursor => cursor === "b" ? { tracks: [track("6"), track("1")], nextCursor: "c" } : { tracks: [track("3")], nextCursor: null }) }).done;
    expect(queue.ids()).toEqual(["2", "mine", "3", "5", "6"]);
  });
  it("only appends when the queue was changed in between", async () => {
    const queue = player(["1", "2"]);
    await run(queue, { reorder: following, nextPage: vi.fn(async cursor => { if (cursor === "c") queue.add("added"); return pages[cursor]!; }) }).done;
    expect(queue.ids()).toEqual(["1", "2", "added", "3", "4", "5", "6"]);
    expect(queue.removals).toBe(0);
  });
  it("takes its new rows out again when the queue changes before the old ones go", async () => {
    const queue = player(["1", "2"]);
    queue.afterAppend = () => queue.add("added");
    await run(queue, { reorder: following }).done;
    expect(queue.ids()).toEqual(["1", "2", "added", "3", "4", "5", "6"]);
  });
  it("never removes an old row that has started playing", async () => {
    const queue = player(["1", "2"]);
    queue.afterAppend = () => { queue.at = 1; };
    await run(queue, { reorder: following }).done;
    expect(queue.ids()).toEqual(["1", "2", "6", "5", "4", "3", "2"]);
    expect(queue.at).toBe(1);
  });
  it("waits for a change while paused, with no timer and no request", async () => {
    const queue = player(["1", "2"]);
    queue.state = "wait";
    const { done, nextPage } = run(queue);
    await Promise.resolve();
    expect(vi.getTimerCount()).toBe(0);
    expect(nextPage).not.toHaveBeenCalled();
    queue.change("playing");
    await done;
    expect(queue.rows).toHaveLength(6);
  });
  it("drops a page that arrives after the queue was replaced, and asks for no more", async () => {
    const queue = player(["1", "2"]);
    const { done, nextPage } = run(queue, { nextPage: vi.fn(async cursor => { queue.state = "replaced"; return pages[cursor]!; }) });
    await done;
    expect(queue.ids()).toEqual(["1", "2"]);
    expect(nextPage).toHaveBeenCalledTimes(1);
  });
  it("leaves only the latest press following", async () => {
    const first = player(["1", "2"]), second = player(["1", "2"]);
    await Promise.all([run(first).done, run(second).done]);
    expect(first.rows).toHaveLength(2);
    expect(second.rows).toHaveLength(6);
  });
  it("stops on a failed page or a repeated cursor", async () => {
    const queue = player(["1", "2"]);
    await run(queue, { nextPage: vi.fn(async () => { throw new Error("offline"); }) }).done;
    expect(queue.rows).toHaveLength(2);
    const looping = run(queue, { nextPage: vi.fn(async () => ({ tracks: [], nextCursor: "b" })) });
    await looping.done;
    expect(looping.nextPage).toHaveBeenCalledTimes(1);
  });
});
