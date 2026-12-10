import { expect, it } from "vitest";
import { showSpotifyLinkNote, soleExactArtistMatch } from "./artist-fallback";
import type { ArtistSearchResult } from "./artist-types";

const hit = (id: string, name: string, score: number | null, provider: "musicbrainz" | "discogs" = "musicbrainz"): ArtistSearchResult =>
  ({ artist: { provider, id }, name, score, sourceUrl: `https://example.test/${id}` });

it("opens only a single strong exact-name MusicBrainz match", () => {
  expect(soleExactArtistMatch([hit("a", "Maria  Arnal", 100), hit("b", "Maria Arnal Band", 100)], "maria arnal")?.artist.id).toBe("a");
  expect(soleExactArtistMatch([hit("a", "Maria Arnal", 100), hit("b", "Maria Arnal", 98)], "Maria Arnal")).toBeNull();
  expect(soleExactArtistMatch([hit("a", "Maria Arnal", 80)], "Maria Arnal")).toBeNull();
  expect(soleExactArtistMatch([hit("a", "Maria Arnal", null)], "Maria Arnal")).toBeNull();
  expect(soleExactArtistMatch([hit("a", "Maria Arnal", 100, "discogs")], "Maria Arnal")).toBeNull();
  expect(soleExactArtistMatch(null, "Maria Arnal")).toBeNull();
});

it("shows the quiet Spotify note only after a final transient failure with a Spotify ref expected", () => {
  const base = { expected: true, pending: false, failedTransiently: true, linkResolved: false };
  expect(showSpotifyLinkNote(base)).toBe(true);
  expect(showSpotifyLinkNote({ ...base, pending: true })).toBe(false); // lookup or retry still running
  expect(showSpotifyLinkNote({ ...base, expected: false })).toBe(false); // page not opened from Spotify, no link known
  expect(showSpotifyLinkNote({ ...base, failedTransiently: false })).toBe(false); // definitive "no such artist"
  expect(showSpotifyLinkNote({ ...base, linkResolved: true })).toBe(false); // Spotify link appeared: clear at once
});
