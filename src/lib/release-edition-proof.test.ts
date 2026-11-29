import { describe, expect, it } from "vitest";
import isrcNormalization from "../../docs/fixtures/isrc-normalization.json";
import { possibleReleaseEdition, sameReleaseEdition } from "./release-edition-proof";
import { spotifyArtistReleaseCredits } from "./artist-catalog";
import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";

const album = (provider: string): ArtistReleaseRef => ({ release: { provider, id: provider } as ArtistReleaseRef["release"], title: "El Bueno y El Malo", primaryType: "Album", trackCount: 2, tracks: [], sourceUrl: `https://${provider}.example/album`, credits: [{ name: "Hermanos Gutiérrez", role: "artist", sourceUrl: "" }] });
const tracks = [{ artist: "Hermanos Gutiérrez", title: "El Bueno y El Malo", durationSeconds: 205, discNumber: 1, trackNumber: 1 }, { artist: "Hermanos Gutiérrez", title: "Tres Hermanos", durationSeconds: 201, discNumber: 1, trackNumber: 2 }] as Track[];

describe("release edition proof", () => {
  it.each(isrcNormalization)("requires a valid ISRC before treating it as an edition conflict ($input)", ({ input, expected }) => {
    const a = album("musicbrainz"), b = album("spotify");
    const left = [{ ...tracks[0], isrc: input }, tracks[1]];
    const right = [{ ...tracks[0], isrc: "USBB40581216" }, tracks[1]];
    expect(sameReleaseEdition(a, left, b, right)).toBe(expected === null);
  });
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
  it("requires proof for same-provider editions and keeps singles and collaborators separate", () => {
    const a = album("musicbrainz"), b = album("spotify");
    expect(possibleReleaseEdition(a, { ...b, primaryType: "Single" })).toBe(false);
    expect(possibleReleaseEdition(a, { ...b, credits: [...b.credits, { ...b.credits[0], name: "Guest" }] })).toBe(false);
    expect(possibleReleaseEdition(a, album("musicbrainz"))).toBe(false);
    const otherMusicBrainzGroup = { ...a, release: { ...a.release, id: "other-group" } };
    expect(sameReleaseEdition(a, tracks, otherMusicBrainzGroup, tracks)).toBe(false);
    const otherSpotifyEdition = { ...b, release: { ...b.release, id: "alternate" }, sourceUrl: "https://spotify.example/alternate" };
    expect(possibleReleaseEdition(b, otherSpotifyEdition)).toBe(true);
    expect(sameReleaseEdition(b, tracks, otherSpotifyEdition, tracks)).toBe(true);
    expect(sameReleaseEdition(b, tracks, otherSpotifyEdition, [
      { ...tracks[0], version: "Live" }, tracks[1],
    ])).toBe(false);
  });
});

describe("cross-provider release credits", () => {
  it("uses accent-folded names and titles only with complete track evidence", () => {
    const a = { ...album("musicbrainz"), title: "De camino al camino", credits: [{ name: "Rita Payés", role: "artist credit", sourceUrl: "" }] };
    const b = { ...album("youtube-music"), title: "De camino al camino", credits: [{ name: "Rita Payes", role: "Artist", sourceUrl: "" }] };
    const left = tracks.map((track, index) => ({ ...track, artist: "Rita Payés", title: index ? "Rueda Eterna" : "No Sé" }));
    const right = left.map((track, index) => ({ ...track, artist: "Rita Payes", title: index ? "Rueda Eterna" : "No Se" }));
    expect(possibleReleaseEdition(a, b)).toBe(true);
    expect(sameReleaseEdition(a, left, b, right)).toBe(true);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], durationSeconds: 255 }, right[1]])).toBe(false);
    expect(possibleReleaseEdition(a, { ...b, primaryType: "Single" })).toBe(false);
  });

  it("matches complete joint credits by participant and rejects a missing or unbilled partner", () => {
    const credits = [{ name: "PARTYNEXTDOOR", role: "artist credit", sourceUrl: "" }, { name: "Drake", role: "artist credit", sourceUrl: "" }];
    const a = { ...album("musicbrainz"), title: "$ome $exy $ongs 4 U", credits: [{ ...credits[0], joinPhrase: " & " }, credits[1]] };
    const b = { ...album("spotify"), title: a.title, credits: [credits[1], credits[0]] };
    const left = tracks.map(track => ({ ...track, artist: "PARTYNEXTDOOR & Drake", provenance: { artistCredits: a.credits } }));
    const right = tracks.map(track => ({ ...track, artist: "Drake, PARTYNEXTDOOR", provenance: { artistCredits: b.credits } }));
    expect(sameReleaseEdition(a, left, b, right)).toBe(true);
    expect(possibleReleaseEdition(a, { ...b, credits: [credits[1]] })).toBe(false);
    expect(possibleReleaseEdition({ ...a, credits: [{ ...a.credits[0], joinPhrase: " feat. " }, credits[1]] }, b)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], provenance: { artistCredits: [credits[1]] } }, right[1]])).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], provenance: { artistCredits: [credits[1], { ...credits[0], role: "featuring" }] } }, right[1]])).toBe(false);
    expect(sameReleaseEdition(a, left, b, right.map(track => ({ ...track, artist: "PARTYNEXTDOOR, Drake", provenance: null })))).toBe(true);
    expect(sameReleaseEdition(a, left, b, right.map(track => ({ ...track, artist: "Drake", provenance: null })))).toBe(false);
  });

  it("rejects conflicting typed IDs and versions even when the names or ISRC agree", () => {
    const artist = { provider: "musicbrainz" as const, id: "e9aed5e5-ed35-4244-872e-194862290295" };
    const a = { ...album("musicbrainz"), credits: [{ ...album("musicbrainz").credits[0], artist }] };
    const b = { ...album("spotify"), credits: [{ ...a.credits[0], name: "Verified alternative name" }] };
    const otherId = "510eaf7a-2c68-4e06-8154-108e88ed0b17";
    expect(possibleReleaseEdition(a, b)).toBe(true);
    expect(possibleReleaseEdition(a, { ...b, credits: [{ ...a.credits[0], artist: { ...artist, id: otherId } }] })).toBe(false);
    expect(possibleReleaseEdition({ ...a, releaseGroupId: artist.id }, { ...b, releaseGroupId: otherId })).toBe(false);

    const left = tracks.map(track => ({ ...track, isrc: "US-ABC-12-34567" }));
    const right = tracks.map(track => ({ ...track, isrc: "USABC1234567" }));
    expect(sameReleaseEdition(a, left, b, right)).toBe(true);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], isrc: "USABC1234568" }, right[1]])).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], version: "Doomix Edit" }, right[1]])).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], title: `${right[0].title} (Live)` }, right[1]])).toBe(false);

    const leftWithIds = left.map(track => ({ ...track, provenance: { recordingId: artist.id } }));
    const rightWithIds = right.map(track => ({ ...track, provenance: { recordingId: otherId } }));
    expect(sameReleaseEdition(a, leftWithIds, b, rightWithIds)).toBe(false);
  });
});
