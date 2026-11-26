import { describe, expect, it } from "vitest";
import { MAX_PREPARED_SEARCH_RESULTS, searchResultsToPrepare } from "./search-result-preparation";
import type { Track } from "./types";

const recording = (index: number, extra: Partial<Track> = {}) => {
  const providerId = `00000000-0000-0000-0000-${String(index).padStart(12, "0")}`;
  return { track: { id: `musicbrainz:${providerId}`, provider: "musicbrainz", providerId, title: `Song ${index}`, artist: "A", ...extra } as Track };
};

describe("search result preparation", () => {
  it("keeps only the first distinct MusicBrainz recordings in display order", () => {
    const rows = [recording(1), recording(1), { track: null }, recording(2, { provider: "spotify" }), recording(3, { localPath: "/x.flac" } as Partial<Track>),
      ...Array.from({ length: 8 }, (_, index) => recording(index + 4))];
    const selected = searchResultsToPrepare(rows);
    expect(selected).toHaveLength(MAX_PREPARED_SEARCH_RESULTS);
    expect(selected.map(track => track.title)).toEqual(["Song 1", "Song 4", "Song 5", "Song 6", "Song 7"]);
    expect(searchResultsToPrepare([recording(9, { providerId: "not-an-id" })])).toEqual([]);
  });
});
