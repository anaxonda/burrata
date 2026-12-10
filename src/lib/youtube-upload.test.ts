import { expect, it } from "vitest";
import { compactUploadAge, trackUploadDate, uploadedRequestValue } from "./youtube-upload";
import { hasComparableTrackSortValue, sortTracks } from "./track-sort";
import type { Track } from "./types";

const track = (id: string, provenance: unknown): Track => ({ id, provider: "youtube", providerId: id, title: id, artist: "", favorite: false, provenance } as Track);
const now = new Date("2026-12-10T10:00:00Z");

it("formats compact ages, marking approximate ones", () => {
  expect(compactUploadAge({ iso: "2023-12-10", approximate: true }, now)).toBe("~3 yr ago");
  expect(compactUploadAge({ iso: "2026-12-03", approximate: false }, now)).toBe("1 wk ago");
  expect(compactUploadAge({ iso: "2026-12-07", approximate: false }, now)).toBe("3 d ago");
  expect(compactUploadAge({ iso: "2026-12-10", approximate: true }, now)).toBe("today");
  expect(compactUploadAge({ iso: "bad", approximate: false }, now)).toBeNull();
});
it("reads upload date from provenance only when well formed", () => {
  expect(trackUploadDate(track("a", { uploadDateIso: "2025-01-02", uploadDateApproximate: true }))).toEqual({ iso: "2025-01-02", approximate: true });
  expect(trackUploadDate(track("b", { uploadDateIso: "20250102" }))).toBeNull();
  expect(trackUploadDate(track("c", null))).toBeNull();
});
it("maps the Uploaded filter to a request value", () => {
  expect(uploadedRequestValue("any")).toBeUndefined();
  expect(uploadedRequestValue("week")).toBe("week");
});
it("sorts by upload date with undated rows last in both directions", () => {
  const rows = [track("none", {}), track("old", { uploadDateIso: "2020-01-01" }), track("new", { uploadDateIso: "2026-01-01" })];
  expect(sortTracks(rows, "releaseDate", "asc").map(t => t.id)).toEqual(["old", "new", "none"]);
  expect(sortTracks(rows, "releaseDate", "desc").map(t => t.id)).toEqual(["new", "old", "none"]);
  expect(hasComparableTrackSortValue(rows[0], "releaseDate")).toBe(false);
  expect(hasComparableTrackSortValue(rows[1], "releaseDate")).toBe(true);
});
