import { describe, expect, it } from "vitest";
import type { Track } from "./types";
import {
  artistCreditParts, buildArtistHistoryIdentity, filterArtistHistory, groupHistoryByDay, historyDayLabel,
  summarizeArtistHistory, trackMatchesArtist, type ArtistHistoryEntry,
} from "./artist-history";

const track = (over: Partial<Track> & { provenance?: unknown } = {}): Track => ({
  id: "t1", provider: "local", providerId: "1", sourceUrl: "", artist: "Someone", title: "Song", favorite: false, provenance: undefined, ...over,
});
const entry = (id: string, playedAt: string, t: Track = track()): ArtistHistoryEntry => ({ sessionId: id, playedAt, provider: "local", track: t });
const id = (names: string[], refs: { provider: string; id: string }[] = []) => buildArtistHistoryIdentity(refs, names);

describe("trackMatchesArtist", () => {
  it("matches by linked identity in credits, catalog artists and catalogArtist", () => {
    const identity = id(["Nobody Here"], [{ provider: "musicbrainz", id: "mb1" }]);
    expect(trackMatchesArtist(track({ provenance: { artistCredits: [{ name: "X", artist: { provider: "musicbrainz", id: "mb1" } }] } }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ provenance: { catalog: { artists: [{ provider: "musicbrainz", id: "mb1", name: "X" }] } } }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ provenance: { catalogArtist: { provider: "musicbrainz", id: "mb1" } } }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ provenance: { catalog: { artists: [{ provider: "musicbrainz", id: "other", name: "X" }] } } }), identity)).toBe(false);
  });
  it("matches folded names on artist, albumArtist and credit names", () => {
    const identity = id(["Björk"]);
    expect(trackMatchesArtist(track({ artist: "BJORK" }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ albumArtist: "Bjork" }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ provenance: { artistCredits: [{ name: "Björk" }] } }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ artist: "Bjorkestra" }), identity)).toBe(false);
  });
  it("splits joint credits", () => {
    const identity = id(["Daft Punk"]);
    for (const artist of ["Pharrell, Daft Punk", "Daft Punk & Pharrell", "Pharrell feat. Daft Punk", "Pharrell ft. Daft Punk", "The Daft Punk"])
      expect(trackMatchesArtist(track({ artist }), identity), artist).toBe(true);
    expect(artistCreditParts("A, B & C feat. D")).toEqual(["a", "b", "c", "d"]);
  });
  it("does not match on substrings or band names", () => {
    expect(trackMatchesArtist(track({ artist: "Herb Alpert & the Tijuana Brass" }), id(["Herb Alpert"]))).toBe(false);
    expect(trackMatchesArtist(track({ artist: "Herb Alpert" }), id(["Herb Alpert & the Tijuana Brass"]))).toBe(false);
    expect(trackMatchesArtist(track({ artist: "Herb Alpert & the Tijuana Brass" }), id(["Herb Alpert & the Tijuana Brass"]))).toBe(true);
    expect(trackMatchesArtist(track({ artist: "Prince Royce" }), id(["Prince"]))).toBe(false);
  });
  it("matches aliases and radio entries only when they match", () => {
    const identity = id(["Aphex Twin", "AFX"]);
    expect(trackMatchesArtist(track({ artist: "AFX", provenance: { radioStationId: "s1" } }), identity)).toBe(true);
    expect(trackMatchesArtist(track({ artist: "Other", provenance: { radioStationId: "s1", radioStationName: "Aphex Twin FM" } }), identity)).toBe(false);
    expect(filterArtistHistory([entry("a", "2026-01-01T00:00:00Z", track({ artist: "Other" }))], identity)).toEqual([]);
  });
});

describe("summarizeArtistHistory", () => {
  it("counts plays, distinct tracks, range and most played", () => {
    const a = track({ id: "a", title: "A" }), b = track({ id: "b", title: "B" });
    const summary = summarizeArtistHistory([
      entry("1", "2026-03-03T10:00:00Z", a), entry("2", "2026-03-02T10:00:00Z", b), entry("3", "2026-03-01T10:00:00Z", a),
    ]);
    expect(summary.plays).toBe(3);
    expect(summary.distinctTracks).toBe(2);
    expect(summary.firstPlayed).toBe("2026-03-01T10:00:00.000Z");
    expect(summary.lastPlayed).toBe("2026-03-03T10:00:00.000Z");
    expect(summary.mostPlayed.map(row => [row.track.id, row.count])).toEqual([["a", 2], ["b", 1]]);
  });
  it("handles empty history", () => {
    expect(summarizeArtistHistory([])).toEqual({ plays: 0, distinctTracks: 0, firstPlayed: null, lastPlayed: null, mostPlayed: [] });
  });
});

describe("groupHistoryByDay", () => {
  const now = new Date(2026, 5, 10, 12, 0);
  const at = (d: number, h: number) => new Date(2026, 5, d, h, 0).toISOString();
  it("labels Today, Yesterday and dates and groups consecutive days", () => {
    const days = groupHistoryByDay([entry("1", at(10, 11)), entry("2", at(10, 9)), entry("3", at(9, 22)), entry("4", at(1, 8))], now, "en-US");
    expect(days.map(day => [day.label, day.entries.length])).toEqual([["Today", 2], ["Yesterday", 1], [expect.stringContaining("Jun 1"), 1]]);
    expect(historyDayLabel("garbage", now)).toBe("Unknown date");
  });
});
