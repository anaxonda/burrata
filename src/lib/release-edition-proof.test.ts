import { describe, expect, it } from "vitest";
import { possibleReleaseEdition, sameReleaseEdition } from "./release-edition-proof";
import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";

const album = (provider: string): ArtistReleaseRef => ({ release: { provider, id: provider } as ArtistReleaseRef["release"], title: "El Bueno y El Malo", primaryType: "Album", trackCount: 2, tracks: [], sourceUrl: `https://${provider}.example/album`, credits: [{ name: "Hermanos Gutiérrez", role: "artist", sourceUrl: "" }] });
const tracks = [{ artist: "Hermanos Gutiérrez", title: "El Bueno y El Malo", durationSeconds: 205, discNumber: 1, trackNumber: 1 }, { artist: "Hermanos Gutiérrez", title: "Tres Hermanos", durationSeconds: 201, discNumber: 1, trackNumber: 2 }] as Track[];

describe("release edition proof", () => {
  it("requires ordered complete title, duration and disc evidence", () => {
    const a = album("musicbrainz"), b = album("spotify");
    expect(sameReleaseEdition(a, tracks, b, tracks.map(t => ({ ...t })))).toBe(true);
    expect(sameReleaseEdition(a, tracks, b, [...tracks].reverse())).toBe(false);
    expect(sameReleaseEdition(a, tracks, b, [tracks[0], { ...tracks[1], durationSeconds: 210 }])).toBe(false);
    expect(sameReleaseEdition(a, tracks, b, [tracks[0], { ...tracks[1], discNumber: 2 }])).toBe(false);
    expect(sameReleaseEdition(a, tracks, b, [tracks[0]])).toBe(false);
  });
  it("does not conflate singles, collaborators, or same-provider editions", () => {
    const a = album("musicbrainz"), b = album("spotify");
    expect(possibleReleaseEdition(a, { ...b, primaryType: "Single" })).toBe(false);
    expect(possibleReleaseEdition(a, { ...b, credits: [...b.credits, { ...b.credits[0], name: "Guest" }] })).toBe(false);
    expect(possibleReleaseEdition(a, album("musicbrainz"))).toBe(false);
  });
});
