import { describe, expect, it } from "vitest";
import { albumPlaybackProviderRank, attachEditionFallbacks, fillAlbumTrackDurations, matchingAlbumTrackIndex, currentAlbumIndex, type PlayingEditionView } from "./album-playback-edition";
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

it("attaches the sibling Bandcamp track to the matching Spotify track despite punctuation and accents", () => {
  const titles = ["Amor en la Red", "Física Cuántica", "Astronomía"];
  const spotify = titles.map((title, index): Track => ({
    id: `spotify:${index}`, provider: "spotify", providerId: String(index), sourceUrl: `https://open.spotify.com/track/${index}`,
    artist: "Javier Ruibal", title, trackNumber: index + 1, discNumber: 1, durationSeconds: 200 + index,
    favorite: false, provenance: { position: index + 1 },
  }));
  const bandcamp = ["Amor en la red!", "Fisica cuantica", "Otra cosa"].map((title, index): Track => ({
    id: `bandcamp:${index}`, provider: "bandcamp", providerId: String(index),
    sourceUrl: `https://ruibal.bandcamp.com/track/t-${index}`, artist: "Javier Ruibal", title,
    trackNumber: index + 1, discNumber: 1, favorite: false, provenance: { bandcampArtistRelease: { trackId: String(index) } },
  }));
  const result = attachEditionFallbacks(spotify, [{ provider: "bandcamp", tracks: bandcamp }, { provider: "musicbrainz", tracks: spotify }]);
  const fallbacks = (track: Track) => (track.provenance as { editionFallbacks?: Track[] }).editionFallbacks?.map(item => item.id);
  expect(fallbacks(result[0])).toEqual(["bandcamp:0"]);
  expect(fallbacks(result[1])).toEqual(["bandcamp:1"]);
  expect(result[2]).toBe(spotify[2]);
  expect((result[0].provenance as { position: number }).position).toBe(1);
  expect(spotify[0].provenance).toEqual({ position: 1 });
  expect(attachEditionFallbacks(spotify, [{ provider: "musicbrainz", tracks: bandcamp }])).toEqual(spotify);
});

describe("currentAlbumIndex", () => {
  const isCurrentAlbumRow = (playing: Track, rows: Track[], index: number, views: PlayingEditionView[]) =>
    currentAlbumIndex(playing, rows, views) === index;
  const mk = (id: string, provider: string, titles: string[], prov: Record<string, unknown> = {}, album = "Album"): Track[] => titles.map((title, index) => ({
    id: `${id}-${index}`, provider, title, artist: "Maria Arnal", album, discNumber: 1, trackNumber: index + 1, favorite: false, provenance: { ...prov },
  } as Track));
  const shown = mk("mb", "musicbrainz", ["One", "Two", "Three"]);
  const yt = mk("youtube:x", "youtube-music", ["One", "Two", "Three"], { releaseId: "MPREb_1", albumBrowseId: "MPREb_1" });
  const editions = [{ ids: ["mb-rel", "https://mb/release/1"], tracks: shown }, { ids: ["MPREb_1"], tracks: yt }];
  it("maps a YouTube Music playing track to the displayed edition by position", () => {
    expect([0, 1, 2].map(i => isCurrentAlbumRow(yt[1], shown, i, editions))).toEqual([false, true, false]);
  });
  it("falls back to recording identity without edition info", () => {
    const loose = { ...yt[2], provenance: {} } as Track;
    expect([0, 1, 2].map(i => isCurrentAlbumRow(loose, shown, i, []))).toEqual([false, false, true]);
  });
  it("does not match the same song on a different album", () => {
    const other = mk("o", "youtube-music", ["One"], {}, "Greatest Hits");
    expect(isCurrentAlbumRow(other[0], shown, 0, [])).toBe(false);
  });
  it("matches by ISRC and by exact id", () => {
    expect(isCurrentAlbumRow({ ...yt[0], title: "Zzz", isrc: "ab1" } as Track, [{ ...shown[0], isrc: "AB1" } as Track], 0, [])).toBe(true);
    expect(isCurrentAlbumRow(shown[2], shown, 2, [])).toBe(true);
  });
  it("recognizes album audio and recording crosswalks without relying on titles", () => {
    const recordingId = "a93d605a-63f0-4c43-9f4f-a92aeaaed130";
    const playing = { ...yt[0], providerId: "abcdefghijk", title: "Alternate spelling" };
    expect(currentAlbumIndex(playing, [{ ...shown[0], provenance: { albumAudioVideoId: playing.providerId } }])).toBe(0);
    expect(currentAlbumIndex({ ...playing, provenance: { catalog: { recordingId } } },
      [{ ...shown[0], providerId: recordingId }])).toBe(0);
  });
  it("abstains on duplicate recordings unless the disc resolves the tie", () => {
    const rows = [1, 2].map(discNumber => ({ ...shown[0], discNumber, isrc: "USABC1234567" }));
    const playing = { ...yt[0], discNumber: null, isrc: rows[0].isrc };
    expect(currentAlbumIndex(playing, rows)).toBe(-1);
    expect(currentAlbumIndex({ ...playing, discNumber: 2 }, rows)).toBe(1);
    expect(currentAlbumIndex({ ...playing, isrc: "USABC1234568" }, rows, editions)).toBe(-1);
  });
  it("never maps a chapter to its parent or another range", () => {
    const playbackRange = { parentTrackId: "mix", chapterId: "one", sourceUrl: "mix", startTime: 20, endTime: 40, parentTitle: "Mix" };
    const chapter = { ...shown[0], playbackRange };
    expect(currentAlbumIndex(chapter, [shown[0], { ...chapter, playbackRange: { ...playbackRange, startTime: 21 } }])).toBe(-1);
    expect(currentAlbumIndex(chapter, [chapter])).toBe(0);
  });
});
