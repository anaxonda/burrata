import { describe, expect, it } from "vitest";
import { PLAY_QUEUE_WINDOW, windowPlayQueue } from "./play-window";

const list = (n: number) => Array.from({ length: n }, (_, i) => ({ id: `t${i}` }));

describe("windowPlayQueue", () => {
  it("leaves a short queue alone", () => {
    const tracks = list(40);
    expect(windowPlayQueue(tracks, 7)).toEqual({ tracks, index: 7 });
  });
  it("keeps the chosen track and some tracks before and after it", () => {
    const tracks = list(6633);
    const { tracks: sent, index } = windowPlayQueue(tracks, 3000);
    expect(sent.length).toBe(PLAY_QUEUE_WINDOW);
    expect(sent[index]).toEqual({ id: "t3000" });
    expect(index).toBeGreaterThan(0);
    expect(sent.length - index).toBeGreaterThan(100);
  });
  it("handles the ends of the list", () => {
    const tracks = list(6633);
    expect(windowPlayQueue(tracks, 0).tracks[0]).toEqual({ id: "t0" });
    const last = windowPlayQueue(tracks, 6632);
    expect(last.tracks[last.index]).toEqual({ id: "t6632" });
    expect(last.tracks.length).toBe(PLAY_QUEUE_WINDOW);
  });
  it("trims rows with very large records until the request fits", () => {
    const fat = Array.from({ length: 400 }, (_, i) => ({ id: `t${i}`, blob: "x".repeat(20_000) }));
    const { tracks: sent, index } = windowPlayQueue(fat, 200);
    expect(JSON.stringify(sent).length).toBeLessThan(1_300_000);
    expect(sent[index]).toEqual(fat[200]);
  });
});
