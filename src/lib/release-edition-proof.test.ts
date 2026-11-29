import { describe, expect, it } from "vitest";
import { possibleReleaseEdition, sameReleaseEdition } from "./release-edition-proof";
import { spotifyArtistReleaseCredits } from "./artist-catalog";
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
  it("accepts complete provider snapshots when release tiles omit counts", () => {
    const a = { ...album("musicbrainz"), trackCount: null, credits: [{ ...album("musicbrainz").credits[0], role: "artist credit" }] };
    const b = { ...album("youtube-music"), trackCount: null, credits: [{ ...album("youtube-music").credits[0], role: "Artist" }] };
    const complete = tracks.map(t => ({ ...t, provenance: { libraryAlbumSnapshot: { complete: true, total: 2 } } }));
    expect(sameReleaseEdition(a, complete, b, complete)).toBe(true);
    expect(sameReleaseEdition(a, complete, b, tracks)).toBe(false);
    expect(sameReleaseEdition(a, complete, b, complete.map(t => ({ ...t, provenance: { libraryAlbumSnapshot: { complete: false, total: 2 } } })))).toBe(false);
  });
  it("uses exact ordered tracks to verify Spotify albums whose listing omits album artists", () => {
    const musicbrainz = { ...album("musicbrainz"), title: "Los Ojos Del Cóndor", trackCount: 2 };
    const spotifyArtist = { provider: "spotify" as const, id: "0123456789012345678901" };
    const spotify = {
      ...album("spotify"), title: "Los Ojos Del Cóndor", trackCount: 2,
      credits: spotifyArtistReleaseCredits(spotifyArtist, "Hermanos Gutiérrez", [], "https://open.spotify.com/album/example"),
    };
    const mbTracks = tracks;
    const spotifyTracks = tracks.map(track => ({ ...track, durationSeconds: track.durationSeconds! + 0.9, trackNumber: undefined, discNumber: undefined }));
    expect(possibleReleaseEdition(musicbrainz, spotify)).toBe(true);
    expect(sameReleaseEdition(musicbrainz, mbTracks, spotify, spotifyTracks)).toBe(true);
    expect(sameReleaseEdition(musicbrainz, mbTracks, spotify, [...spotifyTracks].reverse())).toBe(false);
  });
  it("does not conflate singles, collaborators, or same-provider editions", () => {
    const a = album("musicbrainz"), b = album("spotify");
    expect(possibleReleaseEdition(a, { ...b, primaryType: "Single" })).toBe(false);
    expect(possibleReleaseEdition(a, { ...b, credits: [...b.credits, { ...b.credits[0], name: "Guest" }] })).toBe(false);
    expect(possibleReleaseEdition(a, album("musicbrainz"))).toBe(false);
  });
});
