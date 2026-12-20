import { describe, expect, it } from "vitest";
import { playlistPosition, sourcePosition, storedPlaylistOrdinals } from "./source-position";
import type { Track } from "./types";
const track = (rank: number | null, provenance: unknown) => ({ rank, provenance }) as Track;
describe("source position", () => {
  it("retains a chart rank independently of playlist provenance", () => {
    expect(sourcePosition(track(12, { playlistPosition: 3 }))).toBe(12);
  });
  it("shows playlist order without claiming a chart rank", () => {
    const item = track(null, { playlistPosition: 8 });
    expect(sourcePosition(item)).toBe(8);
    expect(item.rank).toBeNull();
  });
  it("leaves invalid and missing positions unknown", () => {
    for (const value of [0, -1, 2.5, "2", null, Infinity]) {
      expect(playlistPosition(track(null, { playlistPosition: value }))).toBeNull();
    }
    expect(sourcePosition(track(null, null))).toBeNull();
  });
});

describe("stored playlist ordinals", () => {
  const row = (id: string, position: number | null) => ({ id, provenance: position === null ? null : { playlistPosition: position } }) as unknown as Track;
  it("uses stored order for a descending A,B,A view", () => {
    expect(storedPlaylistOrdinals([row("a", 3), row("b", 2), row("a", 1)], false)).toEqual([1, 0, 0]);
  });
  it("refuses when an earlier stored position is not loaded", () => {
    expect(storedPlaylistOrdinals([row("a", 3), row("a", 2)], false)).toEqual([null, null]);
  });
  it("falls back to display order only when it is the stored order", () => {
    expect(storedPlaylistOrdinals([row("a", null), row("a", null)], true)).toEqual([0, 1]);
    expect(storedPlaylistOrdinals([row("a", null), row("a", null)], false)).toEqual([null, null]);
  });
});
