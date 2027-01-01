import { describe, expect, it } from "vitest";
import fixtures from "../../tests/fixtures/release-window.json";
import { parseReleaseWindow, releaseArguments, releaseMatches, releaseWindowProblems } from "./release-window";
import { filterTracks } from "./track-sort";
import { searchReleaseDate } from "./search-results";
import type { SearchRow } from "../SearchPanel.svelte";
import type { Track } from "./types";

const track = (id: string, releaseDate?: string): Track => ({
  id, provider: "fixture", providerId: id, sourceUrl: "", title: "Fixture song", artist: "Fixture artist",
  favorite: false, releaseDate, recordingDate: "1985", provenance: { uploadDateIso: "1985-09-01" },
});

describe("release range", () => {
  it.each(fixtures)("matches the shared test case $date against $releaseFrom to $releaseTo", ({ date, matches, ...bounds }) => {
    expect(releaseMatches(date, parseReleaseWindow(bounds))).toBe(matches);
  });

  it.each([
    "1985-06-01t00:00:00Z",
    "1985-06-01 00:00:00Z",
    "1985-06-01T23:59:60Z",
    `1985-06-01T00:00:00.${"1".repeat(128)}Z`,
  ])("excludes invalid or oversized date evidence %s", date => {
    expect(releaseMatches(date, parseReleaseWindow({ releaseFrom: "1985-06-01", releaseTo: "1985-06-01" }))).toBe(false);
  });

  it("reports invalid editing bounds and omits cleared fields", () => {
    expect(releaseWindowProblems("1900-02-29", "")).toMatchObject({ from: true, to: false });
    expect(releaseWindowProblems("1985-04", "1985-03")).toMatchObject({ from: true, to: true });
    expect(releaseWindowProblems("1985", "1985-01").message).toBe("");
    expect(releaseArguments({ releaseFrom: " 1996-11 " })).toEqual({ releaseFrom: "1996-11" });
    expect(releaseArguments({ releaseFrom: "", releaseTo: "" })).toEqual({});
  });

  it("keeps exact repeated occurrences and never substitutes upload or recording dates", () => {
    const one = track("one", "1985-01"), other = track("two", ""), old = track("three", "1984");
    const rows = [one, other, old, one, track("blank")];
    expect(filterTracks(rows, { releaseFrom: "1985", releaseTo: "1985" })).toEqual([one, one]);
    expect(filterTracks(rows, {})).toEqual(rows);
  });

  it("uses explicit provider-row dates only when the effective track date is missing", () => {
    const sourceRow = (song: Track, data: unknown) => ({ track: song, data }) as SearchRow;
    expect(searchReleaseDate(sourceRow(track("one"), { releaseDate: "1985-04" }))).toBe("1985-04");
    expect(searchReleaseDate(sourceRow(track("two", ""), { releaseDate: "1985-04" }))).toBe("");
    const cleared = { ...track("clear"), provenance: { manualFields: { releaseDate: true }, uploadDate: "1985" } };
    expect(searchReleaseDate(sourceRow(cleared, { releaseDate: "1985-04" }))).toBeNull();
    expect(searchReleaseDate(sourceRow(track("uploaded"), { uploadDate: "1985-04" }))).toBeNull();
  });
});
