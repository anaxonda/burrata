import { expect, it } from "vitest";
import { albumLoudnessText, albumTrackContext } from "./loudness-normalization";
import type { Track } from "./types";

it("says how many tracks of the album are measured", () => {
  expect(albumLoudnessText({ measured: 7, total: 12, complete: false })).toBe("Album loudness: 7 of 12 tracks measured");
  expect(albumLoudnessText({ measured: 12, total: 12, complete: true })).toBe("Album loudness: all 12 tracks measured");
  expect(albumLoudnessText(null)).toBe("");
  expect(albumLoudnessText({ measured: 1, total: 1, complete: false })).toBe("");
});

it("sends the host only what it needs to find or fetch a track, and the album's full count", () => {
  const track = { id: "t1", provider: "spotify", providerId: "x", sourceUrl: "https://example.test/x", artist: "A", title: "T", localPath: "/private/a.flac", trackTotal: 3 } as unknown as Track;
  const context = albumTrackContext(track, 12);
  expect(context).toMatchObject({ id: "t1", provider: "spotify", providerId: "x", trackTotal: 12 });
  expect(JSON.stringify(context)).not.toContain("/private");
  expect(JSON.stringify(context)).not.toContain("example.test");
});
