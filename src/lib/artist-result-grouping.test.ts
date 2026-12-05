import { describe, expect, it } from "vitest";
import { foldedArtistName, groupArtistResults } from "./artist-result-grouping";

const row = (id: string, sourceId: string, name = "Duende Libre") => ({ id, sourceId, name });

describe("groupArtistResults", () => {
  it("groups four same-name rows without proof as possibly the same, MusicBrainz first", () => {
    const rows = [row("yt", "youtube-music"), row("dc", "discogs", "Duende Libré"), row("bc", "bandcamp", "DUENDE LIBRE"), row("mb", "musicbrainz")];
    const result = groupArtistResults(rows, []);
    expect(result.map(entry => entry.ids)).toEqual([["mb"], ["yt"], ["dc"], ["bc"]]);
    expect(result.every(entry => entry.possibleGroup === 0)).toBe(true);
    expect(result.map(entry => entry.leadsPossibleGroup)).toEqual([true, false, false, false]);
  });
  it("merges proven rows into one card and leaves the rest possible", () => {
    const rows = [row("yt", "youtube-music"), row("mb", "musicbrainz"), row("sp", "spotify"), row("bc", "bandcamp")];
    const result = groupArtistResults(rows, [["mb", "sp"]]);
    expect(result.map(entry => entry.ids)).toEqual([["mb", "sp"], ["yt"], ["bc"]]);
    expect(result.every(entry => entry.possibleGroup === 0)).toBe(true);
  });
  it("does not group different names", () => {
    const result = groupArtistResults([row("a", "musicbrainz", "Alpha"), row("b", "spotify", "Beta")], []);
    expect(result).toEqual([{ ids: ["a"], possibleGroup: null, leadsPossibleGroup: false }, { ids: ["b"], possibleGroup: null, leadsPossibleGroup: false }]);
  });
  it("leaves a single row unchanged", () => {
    expect(groupArtistResults([row("a", "spotify")])).toEqual([{ ids: ["a"], possibleGroup: null, leadsPossibleGroup: false }]);
  });
  it("shows a fully proven set as one card with no possible group", () => {
    const result = groupArtistResults([row("a", "musicbrainz"), row("b", "spotify")], [["a", "b"]]);
    expect(result).toEqual([{ ids: ["a", "b"], possibleGroup: null, leadsPossibleGroup: false }]);
  });
  it("folds case, accents and a leading the", () => {
    expect(foldedArtistName("The Café Tacvba")).toBe(foldedArtistName("cafe tacvba"));
  });
});
