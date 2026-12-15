import { describe, expect, it } from "vitest";
import { globalQueueIndex, localQueueIndex, queuePageOffsetForSnapshot, queuePageRange } from "./queue-page";

describe("queue paging indexes", () => {
  it("keeps queue commands global while rendering a local page", () => {
    expect(globalQueueIndex(7, 500)).toBe(507);
    expect(localQueueIndex(507, 500)).toBe(7);
    expect(localQueueIndex(499, 500)).toBe(-1);
  });

  it("reports the visible one-based range", () => {
    expect(queuePageRange(500, 50, 1_003)).toEqual([501, 550]);
    expect(queuePageRange(1_000, 50, 1_003)).toEqual([1_001, 1_003]);
    expect(queuePageRange(0, 0, 0)).toEqual([0, 0]);
  });

  it("preserves a selected deep page through a page-zero status tick", () => {
    const total=19_736, playingIndex=18_700, pageOffset=18_700;
    expect(localQueueIndex(playingIndex,pageOffset)).toBe(0);
    expect(queuePageOffsetForSnapshot(pageOffset,total,0)).toBe(18_700);
    expect(globalQueueIndex(0,pageOffset)).toBe(playingIndex);
  });
});
