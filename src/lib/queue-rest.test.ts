import { describe, expect, it, vi } from "vitest";
import { queueRest, type QueueFollow } from "./queue-rest";
import type { Track } from "./types";

const track = (id: string, entry = id) => ({ id, title: id, provenance: { remoteEntryId: entry } }) as unknown as Track;
const pages: Record<string, { tracks: Track[]; nextCursor: string | null }> = {
  b: { tracks: [track("3"), track("2"), track("4")], nextCursor: "c" },
  c: { tracks: [track("6"), track("5")], nextCursor: null },
};
function run(follow: QueueFollow, nextPage = vi.fn(async (cursor: string) => pages[cursor]!)) {
  const added: string[][] = [];
  const done = queueRest({ queued: [track("1"), track("2")], loaded: [track("1"), track("2")], cursor: "b", nextPage, follow,
    arrange: page => [...page].sort((a, b) => a.id.localeCompare(b.id)), append: tracks => { added.push(tracks.map(item => item.id)); }, wait: async () => {} });
  return { done, added, nextPage };
}

describe("the rest of a played list", () => {
  it("adds later pages in order, once each", async () => {
    const { done, added, nextPage } = run(() => "playing");
    await done;
    expect(added).toEqual([["3", "4"], ["5", "6"]]);
    expect(nextPage.mock.calls).toEqual([["b"], ["c"]]);
  });
  it("asks for nothing while playback waits, then goes on", async () => {
    let held = 3;
    const nextPage = vi.fn(async (cursor: string) => { expect(held).toBeLessThan(0); return pages[cursor]!; });
    const { done, added } = run(() => held-- > 0 ? "wait" : "playing", nextPage);
    await done;
    expect(added).toHaveLength(2);
  });
  it("drops a page that arrives after the queue was replaced, and asks for no more", async () => {
    let replaced = false;
    const nextPage = vi.fn(async (cursor: string) => { replaced = true; return pages[cursor]!; });
    const { done, added } = run(() => replaced ? "replaced" : "playing", nextPage);
    await done;
    expect(added).toEqual([]);
    expect(nextPage).toHaveBeenCalledTimes(1);
  });
  it("leaves only the latest press following", async () => {
    const first = run(() => "playing");
    const second = run(() => "playing");
    await Promise.all([first.done, second.done]);
    expect(first.added).toEqual([]);
    expect(second.added).toHaveLength(2);
  });
  it("stops on a failed page or a repeated cursor", async () => {
    const failing = run(() => "playing", vi.fn(async () => { throw new Error("offline"); }));
    await failing.done;
    expect(failing.added).toEqual([]);
    const looping = run(() => "playing", vi.fn(async () => ({ tracks: [], nextCursor: "b" })));
    await looping.done;
    expect(looping.nextPage).toHaveBeenCalledTimes(1);
  });
});
