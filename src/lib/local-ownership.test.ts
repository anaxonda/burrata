import { describe, expect, it, vi } from "vitest";
import { createOwnershipCache, ownedTrackIds, partitionAlbumDownload } from "./local-ownership";
import type { Track } from "./types";

function track(index: number): Track {
  return {
    id: `track-${index}`, provider: "spotify", providerId: String(index), sourceUrl: "",
    artist: "Artist", title: `Song ${index}`, favorite: false, provenance: {},
  };
}

describe("ownership reads", () => {
  it("caps calls at 500 items and deduplicates in-flight and cached evidence", async () => {
    const all = Array.from({ length: 502 }, (_, index) => track(index));
    const call = vi.fn(async (_command: string, { items }: { items: Array<{ title: string }> }) =>
      items.map(item => item.title === "Song 1"
        ? { kind: "track", status: "owned", copies: 2, localAssetId: "preferred" }
        : { kind: "track", status: "ambiguous" }));
    const cache = createOwnershipCache(call as never);
    const [decisions] = await Promise.all([cache.read(all), cache.read([all[0], all[1]])]);
    expect(call.mock.calls.map(([, args]) => args.items.length)).toEqual([500, 2]);
    expect([...ownedTrackIds(all, decisions)]).toEqual(["track-1"]);
    await cache.read(all);
    expect(call).toHaveBeenCalledTimes(2);
    cache.clear();
    await cache.read([all[0]]);
    expect(call).toHaveBeenCalledTimes(3);
  });

  it("preserves order and leaves chapters and non-owned rows in the default queue", async () => {
    const chapter = { ...track(0), provider: "chapter" };
    const items = [chapter, track(1), track(2), track(3)];
    const call = vi.fn(async () => [{ itemIndex: 1 }, { itemIndex: -1 }, { itemIndex: 900 }]);
    const result = await partitionAlbumDownload(call as never, items);
    expect(call).toHaveBeenCalledWith("filter_owned_for_download", expect.objectContaining({
      items: expect.arrayContaining([expect.objectContaining({ title: "Song 2" })]),
    }));
    expect(result.owned).toEqual([items[2]]);
    expect(result.remaining).toEqual([items[0], items[1], items[3]]);
  });
});
