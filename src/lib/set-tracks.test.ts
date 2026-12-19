import { describe, expect, it } from "vitest";
import { isSetLike, mergeEntryLists, mergeSetEntries, formatSetTime } from "./set-tracks";

const chapter = (id: string, title: string, startTime: number) => ({ id, title, startTime, endTime: startTime + 60, confidence: "high" });
const observation = (title: string, artist: string, detectedAtSeconds: number) => ({ title, artist, detectedAtSeconds, capturedStartSeconds: detectedAtSeconds, capturedEndSeconds: detectedAtSeconds + 10, observedAt: "2026-12-01T00:00:00Z" });

describe("set tracks", () => {
  it("deduplicates a recording detected repeatedly to one entry at its first time", () => {
    const entries = mergeSetEntries([], [observation("Song", "Artist", 600), observation("Other", "Band", 100), observation("song", "ARTIST", 900), observation("Song", "Artist", 300)]);
    expect(entries.map(entry => [entry.title, entry.seconds])).toEqual([["Other", 100], ["Song", 300]]);
  });
  it("merges chapters with detections, one entry per recording, ordered by time", () => {
    const entries = mergeSetEntries([chapter("1", "Artist - Song", 120), chapter("2", "<untitled chapter 2>", 200), chapter("3", "Plain title", 400)], [observation("Song", "Artist", 150), observation("Late", "Someone", 300)]);
    expect(entries.map(entry => [entry.artist, entry.title, entry.seconds, entry.source])).toEqual([
      ["Artist", "Song", 120, "chapter"], ["Someone", "Late", 300, "detection"], ["", "Plain title", 400, "chapter"],
    ]);
  });
  it("merges prebuilt lists and keeps the earliest", () => {
    const a = mergeSetEntries([chapter("1", "Artist - Song", 500)]);
    const b = mergeSetEntries([], [observation("Song", "Artist", 100)]);
    expect(mergeEntryLists(a, b).map(entry => entry.seconds)).toEqual([100]);
  });
  it("only long audio is a set candidate", () => {
    expect(isSetLike({ durationSeconds: 3600 })).toBe(true);
    expect(isSetLike({ durationSeconds: 240 })).toBe(false);
    expect(isSetLike({ durationSeconds: undefined })).toBe(false);
  });
  it("formats times", () => { expect(formatSetTime(65)).toBe("1:05"); expect(formatSetTime(3725)).toBe("1:02:05"); });
});
