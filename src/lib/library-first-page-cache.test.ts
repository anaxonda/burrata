import { describe, expect, it } from "vitest";
import { librarySignature, readLibraryFirstPage, reuseLibraryPrefix, writeLibraryFirstPage, type CacheStorage } from "./library-first-page-cache";

function memory(): CacheStorage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return { data, getItem: key => data.get(key) ?? null, setItem: (key, value) => void data.set(key, value), removeItem: key => void data.delete(key) };
}

describe("library first page cache", () => {
  const signature = librarySignature({ view: "library", query: "" }, "ctx");
  it("returns the remembered page only for the same options and context", () => {
    const storage = memory();
    writeLibraryFirstPage(storage, signature, [{ id: "a" }, { id: "b" }], 20_000);
    expect(readLibraryFirstPage<{ id: string }>(storage, signature)).toEqual({ signature, tracks: [{ id: "a" }, { id: "b" }], total: 20_000 });
    expect(readLibraryFirstPage(storage, librarySignature({ view: "library", query: "x" }, "ctx"))).toBeNull();
    expect(readLibraryFirstPage(storage, librarySignature({ view: "library", query: "" }, "other"))).toBeNull();
  });
  it("reuses matching visible rows across a longer live page and rejects stale actions", () => {
    const cached = [{ id: "a", title: "One", source: { path: "old" } }];
    const displayed = structuredClone(cached);
    const live = structuredClone(cached);
    expect(reuseLibraryPrefix(cached, displayed, live)).toBe(displayed);
    const extra = { ...live[0]!, id: "b" };
    const extended = reuseLibraryPrefix(cached, displayed, [...live, extra]);
    expect(extended?.[0]).toBe(displayed[0]);
    expect(extended?.[1]).toBe(extra);
    expect(reuseLibraryPrefix(cached, displayed, [extra])).toBeUndefined();
    expect(reuseLibraryPrefix(cached, displayed, [])).toBeUndefined();
    live[0]!.source.path = "new";
    expect(reuseLibraryPrefix(cached, displayed, live)).toBeUndefined();
  });
  it("keeps at most one hundred tracks and drops an empty or oversized page", () => {
    const storage = memory();
    writeLibraryFirstPage(storage, signature, Array.from({ length: 150 }, (_, id) => ({ id })), 150);
    expect(readLibraryFirstPage<{ id: number }>(storage, signature)?.tracks).toHaveLength(100);
    writeLibraryFirstPage(storage, signature, [], 0);
    expect(storage.data.size).toBe(0);
    writeLibraryFirstPage(storage, signature, [{ blob: "x".repeat(500_000) }], 1);
    expect(storage.data.size).toBe(0);
  });
  it("keeps the first rows that fit when whole records are large", () => {
    const storage = memory();
    // 100 records of ~20 KB are over the limit; the first dozen or so still fit.
    writeLibraryFirstPage(storage, signature, Array.from({ length: 100 }, (_, id) => ({ id, blob: "x".repeat(20_000) })), 6631);
    const kept = readLibraryFirstPage<{ id: number }>(storage, signature);
    expect(kept?.tracks.length).toBeGreaterThanOrEqual(12);
    expect(kept?.tracks.length).toBeLessThan(25);
    expect(kept?.total).toBe(6631);
  });
  it("ignores damaged entries and a failing store", () => {
    const storage = memory();
    storage.data.set("burrata.libraryFirstPage.v1", "{not json");
    expect(readLibraryFirstPage(storage, signature)).toBeNull();
    storage.data.set("burrata.libraryFirstPage.v1", JSON.stringify({ signature, tracks: [{}], total: 0 }));
    expect(readLibraryFirstPage(storage, signature)).toBeNull();
    expect(() => writeLibraryFirstPage({ getItem: () => null, removeItem: () => {}, setItem: () => { throw new Error("full"); } }, signature, [{}], 1)).not.toThrow();
  });
});
