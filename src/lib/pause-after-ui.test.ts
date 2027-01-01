import { expect, it } from "vitest";
import { canMarkQueueRow, isPauseAfterContextKey, pauseAfterControls, visiblePauseAfterEntry } from "./pause-after-ui";
import type { NativePlaybackSnapshot, Track } from "./types";

const track: Track = { id: "track", provider: "local", providerId: "track", title: "Song", artist: "Artist", favorite: false, sourceUrl: "", provenance: {} };
const station: Track = { ...track, provider: "radio", provenance: { sourceKind: "radio" } };
const current = { status: "playing", entryId: "exact-occurrence", track } satisfies Pick<NativePlaybackSnapshot, "status" | "entryId" | "track">;

it("enables markers for a regular track even before its duration is known", () => {
  expect(pauseAfterControls({ ...current, pauseAfterEntryId: null }, false)).toEqual({ enabled: true, marker: null, current: "exact-occurrence" });
  expect(pauseAfterControls({ ...current, pauseAfterEntryId: "queued-copy" }, false)).toEqual({ enabled: true, marker: "queued-copy", current: "exact-occurrence" });
});

it("hides older hosts and Party and disallows marking ended, failed or live playback", () => {
  expect(pauseAfterControls(current, false)).toEqual({ enabled: false, marker: null, current: null });
  expect(pauseAfterControls({ ...current, pauseAfterEntryId: "queued-copy" }, true)).toEqual({ enabled: false, marker: null, current: null });
  expect(pauseAfterControls({ ...current, pauseAfterEntryId: "queued-copy" }, false, false)).toEqual({ enabled: false, marker: null, current: null });
  for (const status of ["idle", "ended", "failed"] as const) {
    expect(pauseAfterControls({ ...current, status, pauseAfterEntryId: null }, false).current).toBeNull();
  }
  expect(pauseAfterControls({ ...current, track: station, pauseAfterEntryId: null }, false).current).toBeNull();
});

it("requires an aligned queue page and a current or upcoming finite occurrence", () => {
  expect(visiblePauseAfterEntry(["first", "second"], 2, 1)).toBe("second");
  expect(visiblePauseAfterEntry(["different-page"], 2, 0)).toBeNull();
  expect(visiblePauseAfterEntry(["first", "second"], 2, 2)).toBeNull();
  expect(canMarkQueueRow(track, 0, 1, true)).toBe(false);
  expect(canMarkQueueRow(track, 1, 1, false)).toBe(false);
  expect(canMarkQueueRow(track, 2, 1, false)).toBe(true);
  expect(canMarkQueueRow(station, 2, 1, true)).toBe(false);
  expect(canMarkQueueRow(track, 0, 2, true, true)).toBe(true);
  expect(canMarkQueueRow(track, 2, 0, true, false)).toBe(false);
  expect(canMarkQueueRow(station, 0, 2, true, true)).toBe(false);
});

it("keeps the usual play/pause keyboard keys separate from marking", () => {
  expect(isPauseAfterContextKey({ key: "ContextMenu", shiftKey: false })).toBe(true);
  expect(isPauseAfterContextKey({ key: "F10", shiftKey: true })).toBe(true);
  for (const key of ["F10", "Enter", " "]) expect(isPauseAfterContextKey({ key, shiftKey: false })).toBe(false);
});
