import { expect, it } from "vitest";
import { albumPlaybackProviderRank, fillAlbumTrackDurations, matchingAlbumTrackIndex } from "./album-playback-edition";
import type { Track } from "./types";

it("fills only unambiguous medium, position, and folded title matches without replacing identity", () => {
  const make = (title: string, trackNumber: number, discNumber = 1): Track => ({
    id: `mb-${discNumber}-${trackNumber}`, provider: "musicbrainz", providerId: title,
    sourceUrl: "https://musicbrainz.org/recording/fixture", artist: "Javier Ruibal",
    title, trackNumber, discNumber, durationSeconds: null, favorite: false, provenance: {},
  });
  const tracks = [make("Física cuántica", 1), make("Astronomía", 2), make("Otro", 3), make("Duplicado", 4), make("Missing disc", 5)];
  const sibling = [
    { ...make("FISICA CUANTICA", 1), id: "spotify-1", provider: "spotify", durationSeconds: 240 },
    { ...make("Different title", 2), durationSeconds: 180 },
    { ...make("Otro", 3, 2), durationSeconds: 170 },
    { ...make("Duplicado", 4), durationSeconds: 200 },
    { ...make("Duplicado", 4), durationSeconds: 250 },
    { ...make("Missing disc", 5), discNumber: null, durationSeconds: 100 },
  ];
  expect(fillAlbumTrackDurations(tracks, [sibling])).toEqual([{ ...tracks[0], durationSeconds: 240 }, ...tracks.slice(1)]);
  expect(tracks[0].durationSeconds).toBeNull();
});


it("maps Spotify single-medium positions and borrows only the matching album-scoped duration", () => {
  const mb = ["Amor en la red", "Física cuántica", "Astronomía"].map((title, index): Track => ({
    id: `mb-${index}`, provider: "musicbrainz", providerId: `mb-${index}`, sourceUrl: "",
    artist: "Javier Ruibal", title, discNumber: 1, trackNumber: index + 1, favorite: false, provenance: {},
  }));
  const spotify = mb.map((track, index): Track => ({
    ...track, id: `spotify-${index}`, provider: "spotify", title: index === 2 ? "Different" : track.title,
    trackNumber: null, discNumber: null, durationSeconds: 210 + index,
    provenance: { position: index + 1, positionScope: index === 0 ? "playlist" : "album" },
  }));
  expect(matchingAlbumTrackIndex(mb, 1, spotify)).toBe(1);
  expect(fillAlbumTrackDurations(mb, [spotify])).toEqual([mb[0], { ...mb[1], durationSeconds: 211 }, mb[2]]);
  expect(fillAlbumTrackDurations(mb, [[...spotify, { ...spotify[2], discNumber: 2 }]])).toEqual(mb);
});

it("puts the user's mapped streaming order first and MusicBrainz and Discogs last", () => {
  const preferred = ["bandcamp", "youtube", "musicbrainz"];
  const providers = ["musicbrainz", "spotify", "discogs", "youtube-music", "bandcamp"];
  expect(providers.sort((a, b) => albumPlaybackProviderRank(a, preferred) - albumPlaybackProviderRank(b, preferred)))
    .toEqual(["bandcamp", "youtube-music", "spotify", "musicbrainz", "discogs"]);
});
