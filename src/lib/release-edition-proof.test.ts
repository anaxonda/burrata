import { describe, expect, it } from "vitest";
import isrcNormalization from "../../docs/fixtures/isrc-normalization.json";
import {
  filterConflictingReleaseEditionPairs, possibleReleaseEdition, releaseEditionBucket,
  releaseEditionCandidatePairs, releaseEditionProof, sameReleaseEdition,
} from "./release-edition-proof";
import { spotifyArtistReleaseCredits } from "./artist-catalog";
import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";

const strict = { allowUnspecifiedReleaseType: false };
const relaxed = { allowUnspecifiedReleaseType: true };

const album = (provider: string): ArtistReleaseRef => ({ release: { provider, id: provider } as ArtistReleaseRef["release"], title: "El Bueno y El Malo", primaryType: "Album", trackCount: 2, tracks: [], sourceUrl: `https://${provider}.example/album`, credits: [{ name: "Hermanos Gutiérrez", role: "artist", sourceUrl: "" }] });
const tracks = [{ artist: "Hermanos Gutiérrez", title: "El Bueno y El Malo", durationSeconds: 205, discNumber: 1, trackNumber: 1 }, { artist: "Hermanos Gutiérrez", title: "Tres Hermanos", durationSeconds: 201, discNumber: 1, trackNumber: 2 }] as Track[];

describe("release edition proof", () => {
  it.each(isrcNormalization)("requires a valid ISRC before treating it as an edition conflict ($input)", ({ input, expected }) => {
    const a = album("musicbrainz"), b = album("spotify");
    const left = [{ ...tracks[0], isrc: input }, tracks[1]];
    const right = [{ ...tracks[0], isrc: "USBB40581216" }, tracks[1]];
    expect(sameReleaseEdition(a, left, b, right, strict)).toBe(expected === null);
  });
  it("requires ordered complete title, duration and disc evidence", () => {
    const a = album("musicbrainz"), b = album("spotify");
    expect(sameReleaseEdition(a, tracks, b, tracks.map(t => ({ ...t })), strict)).toBe(true);
    expect(sameReleaseEdition(a, tracks, b, [...tracks].reverse(), strict)).toBe(false);
    expect(sameReleaseEdition(a, tracks, b, [tracks[0], { ...tracks[1], durationSeconds: 210 }], strict)).toBe(false);
    expect(sameReleaseEdition(a, tracks, b, [tracks[0], { ...tracks[1], discNumber: 2 }], strict)).toBe(false);
    expect(sameReleaseEdition(a, tracks, b, [tracks[0]], strict)).toBe(false);
  });
  it("accepts complete provider snapshots when release tiles omit counts", () => {
    const a = { ...album("musicbrainz"), trackCount: null, credits: [{ ...album("musicbrainz").credits[0], role: "artist credit" }] };
    const b = { ...album("youtube-music"), trackCount: null, credits: [{ ...album("youtube-music").credits[0], role: "Artist" }] };
    const complete = tracks.map(t => ({ ...t, provenance: { libraryAlbumSnapshot: { complete: true, total: 2 } } }));
    expect(sameReleaseEdition(a, complete, b, complete, strict)).toBe(true);
    expect(sameReleaseEdition(a, complete, b, tracks, strict)).toBe(false);
    expect(sameReleaseEdition(a, complete, b, complete.map(t => ({ ...t, provenance: { libraryAlbumSnapshot: { complete: false, total: 2 } } })), strict)).toBe(false);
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
    expect(possibleReleaseEdition(musicbrainz, spotify, strict)).toBe(true);
    expect(sameReleaseEdition(musicbrainz, mbTracks, spotify, spotifyTracks, strict)).toBe(true);
    expect(sameReleaseEdition(musicbrainz, mbTracks, spotify, [...spotifyTracks].reverse(), strict)).toBe(false);
  });
  it("requires proof for same-provider editions and keeps singles and collaborators separate", () => {
    const a = album("musicbrainz"), b = album("spotify");
    expect(possibleReleaseEdition(a, { ...b, primaryType: "Single" }, strict)).toBe(false);
    expect(possibleReleaseEdition(a, { ...b, credits: [...b.credits, { ...b.credits[0], name: "Guest" }] }, strict)).toBe(false);
    expect(possibleReleaseEdition(a, album("musicbrainz"), strict)).toBe(false);
    const otherMusicBrainzGroup = { ...a, release: { ...a.release, id: "other-group" } };
    expect(sameReleaseEdition(a, tracks, otherMusicBrainzGroup, tracks, strict)).toBe(false);
    const otherSpotifyEdition = { ...b, release: { ...b.release, id: "alternate" }, sourceUrl: "https://spotify.example/alternate" };
    expect(possibleReleaseEdition(b, otherSpotifyEdition, strict)).toBe(true);
    expect(sameReleaseEdition(b, tracks, otherSpotifyEdition, tracks, strict)).toBe(true);
    expect(sameReleaseEdition(b, tracks, otherSpotifyEdition, [
      { ...tracks[0], version: "Live" }, tracks[1],
    ], strict)).toBe(false);
  });
});

describe("cross-provider release credits", () => {
  it.each([["EP", 2], ["Album", 4]] as const)(
    "preserves exact %s grouping when MusicBrainz adds occurrence credits",
    (primaryType, trackCount) => {
      const a = { ...album("musicbrainz"), primaryType, trackCount };
      const b = { ...album("youtube-music"), primaryType, trackCount };
      const primary = a.credits[0];
      const exact = Array.from({ length: trackCount }, (_, index) => ({
        ...tracks[0], title: `Track ${index + 1}`, trackNumber: index + 1,
        provenance: { artistCredits: [primary] },
      }));
      const withOccurrence = exact.map(track => ({
        ...track,
        provenance: {
          ...track.provenance, catalogProvider: "musicbrainz",
          releaseTrackArtistCredits: [primary, { name: "Occurrence Guest", role: "guest" }],
        },
      }));
      expect(releaseEditionProof(a, exact, b, exact, strict)).toEqual({ partialCreditTrackCount: 0 });
      expect(releaseEditionProof(a, withOccurrence, b, exact, strict)).toEqual({ partialCreditTrackCount: 0 });
    },
  );

  it("uses bounded occurrence-credit differences only as complete album edition proof", () => {
    const a = { ...album("musicbrainz"), trackCount: 4 };
    const b = { ...album("youtube-music"), trackCount: 4 };
    const primary = a.credits[0];
    const guest = (name: string) => ({ name, role: "artist", sourceUrl: "" });
    const base = Array.from({ length: 4 }, (_, index) => ({
      ...tracks[0], title: `Track ${index + 1}`, trackNumber: index + 1,
      provenance: { artistCredits: [primary] },
    }));
    const left = base.map((track, index) => ({
      ...track, provenance: {
        ...track.provenance, catalogProvider: "musicbrainz",
        releaseTrackArtistCredits: index < 2 ? [primary, guest("Guest One")] : [primary],
      },
    }));
    const right = base.map((track, index) => index === 0
      ? { ...track, title: `${track.title} (feat. Guest One)` }
      : index === 2 ? { ...track, title: `${track.title} (ft. Guest Two)` } : track);
    expect(sameReleaseEdition(a, left, b, right, relaxed)).toBe(true);
    expect(releaseEditionProof(a, left, b, right, strict)).toEqual({ partialCreditTrackCount: 2 });
    expect(releaseEditionProof(a, base, b, base, strict)).toEqual({ partialCreditTrackCount: 0 });
    expect(sameReleaseEdition({ ...a, primaryType: "EP" }, left, { ...b, primaryType: "EP" }, right, strict)).toBe(false);
    expect(sameReleaseEdition({ ...a, trackCount: 3 }, left.slice(0, 3), { ...b, trackCount: 3 }, right.slice(0, 3), strict)).toBe(false);
    expect(sameReleaseEdition(a, left, { ...b, primaryType: null }, right, relaxed)).toBe(false);
    expect(sameReleaseEdition(a, left, { ...b, primaryType: null, format: "Album" }, right, strict)).toBe(false);
    expect(sameReleaseEdition(a, left, { ...b, primaryType: null, format: "Album" }, right, relaxed)).toBe(true);
    expect(sameReleaseEdition(a, left, b, [right[0], { ...right[1], title: "Track 2 (feat. Different Guest)" }, ...right.slice(2)], relaxed)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [...right.slice(0, 3), { ...right[3], title: "Track 4 (feat. Third Guest)" }], relaxed)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], durationSeconds: 208 }, ...right.slice(1)], relaxed)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [...right.slice(0, 3), {
      ...right[3], provenance: { artistCredits: [guest("Different Primary")] },
    }], relaxed)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], title: "Track 1 (feat. Guest One - Live)" }, ...right.slice(1)], relaxed)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], title: "Track 1 (Live) (feat. Guest One)" }, ...right.slice(1)], relaxed)).toBe(false);
    const typedGuest = (id: string) => ({ ...guest("Guest One"), artist: { provider: "musicbrainz", id } });
    const conflicting = (id: string) => [primary, typedGuest(id)];
    expect(sameReleaseEdition(a, [{ ...left[0], provenance: {
      ...left[0].provenance, releaseTrackArtistCredits: conflicting("artist-one"),
    } }, ...left.slice(1)], b, [{ ...base[0], provenance: { artistCredits: conflicting("artist-two") } }, ...right.slice(1)], strict)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...base[0], provenance: {
      artistCredits: [primary, guest("Different Guest")],
    } }, ...base.slice(1)], strict)).toBe(false);
  });

  it("uses accent-folded names and titles only with complete track evidence", () => {
    const a = { ...album("musicbrainz"), title: "De camino al camino", credits: [{ name: "Rita Payés", role: "artist credit", sourceUrl: "" }] };
    const b = { ...album("youtube-music"), title: "De camino al camino", credits: [{ name: "Rita Payes", role: "Artist", sourceUrl: "" }] };
    const left = tracks.map((track, index) => ({ ...track, artist: "Rita Payés", title: index ? "Rueda Eterna" : "No Sé" }));
    const right = left.map((track, index) => ({ ...track, artist: "Rita Payes", title: index ? "Rueda Eterna" : "No Se" }));
    expect(possibleReleaseEdition(a, b, strict)).toBe(true);
    expect(sameReleaseEdition(a, left, b, right, strict)).toBe(true);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], durationSeconds: 255 }, right[1]], strict)).toBe(false);
    expect(possibleReleaseEdition(a, { ...b, primaryType: "Single" }, strict)).toBe(false);
  });

  it("matches complete joint credits by participant and rejects a missing or unbilled partner", () => {
    const credits = [{ name: "PARTYNEXTDOOR", role: "artist credit", sourceUrl: "" }, { name: "Drake", role: "artist credit", sourceUrl: "" }];
    const a = { ...album("musicbrainz"), title: "$ome $exy $ongs 4 U", credits: [{ ...credits[0], joinPhrase: " & " }, credits[1]] };
    const b = { ...album("spotify"), title: a.title, credits: [credits[1], credits[0]] };
    const left = tracks.map(track => ({ ...track, artist: "PARTYNEXTDOOR & Drake", provenance: { artistCredits: a.credits } }));
    const right = tracks.map(track => ({ ...track, artist: "Drake, PARTYNEXTDOOR", provenance: { artistCredits: b.credits } }));
    expect(sameReleaseEdition(a, left, b, right, strict)).toBe(true);
    expect(possibleReleaseEdition(a, { ...b, credits: [credits[1]] }, strict)).toBe(false);
    expect(possibleReleaseEdition({ ...a, credits: [{ ...a.credits[0], joinPhrase: " feat. " }, credits[1]] }, b, strict)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], provenance: { artistCredits: [credits[1]] } }, right[1]], strict)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], provenance: { artistCredits: [credits[1], { ...credits[0], role: "featuring" }] } }, right[1]], strict)).toBe(false);
    expect(sameReleaseEdition(a, left, b, right.map(track => ({ ...track, artist: "PARTYNEXTDOOR, Drake", provenance: null })), strict)).toBe(true);
    expect(sameReleaseEdition(a, left, b, right.map(track => ({ ...track, artist: "Drake", provenance: null })), strict)).toBe(false);
  });

  it("rejects conflicting typed IDs and versions even when the names or ISRC agree", () => {
    const artist = { provider: "musicbrainz" as const, id: "e9aed5e5-ed35-4244-872e-194862290295" };
    const a = { ...album("musicbrainz"), credits: [{ ...album("musicbrainz").credits[0], artist }] };
    const b = { ...album("spotify"), credits: [{ ...a.credits[0], name: "Verified alternative name" }] };
    const otherId = "510eaf7a-2c68-4e06-8154-108e88ed0b17";
    expect(possibleReleaseEdition(a, b, strict)).toBe(true);
    expect(possibleReleaseEdition(a, { ...b, credits: [{ ...a.credits[0], artist: { ...artist, id: otherId } }] }, strict)).toBe(false);
    expect(possibleReleaseEdition({ ...a, releaseGroupId: artist.id }, { ...b, releaseGroupId: otherId }, strict)).toBe(false);

    const left = tracks.map(track => ({ ...track, isrc: "US-ABC-12-34567" }));
    const right = tracks.map(track => ({ ...track, isrc: "USABC1234567" }));
    expect(sameReleaseEdition(a, left, b, right, strict)).toBe(true);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], isrc: "USABC1234568" }, right[1]], strict)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], version: "Doomix Edit" }, right[1]], strict)).toBe(false);
    expect(sameReleaseEdition(a, left, b, [{ ...right[0], title: `${right[0].title} (Live)` }, right[1]], strict)).toBe(false);

    const leftWithIds = left.map(track => ({ ...track, provenance: { recordingId: artist.id } }));
    const rightWithIds = right.map(track => ({ ...track, provenance: { recordingId: otherId } }));
    expect(sameReleaseEdition(a, leftWithIds, b, rightWithIds, strict)).toBe(false);
  });
});

describe("grouping editions with an unspecified release type", () => {
  const discogs = {
    ...album("discogs"), primaryType: null, trackCount: null,
    credits: [{ ...album("discogs").credits[0], role: "Main" }],
  };
  const providerTracks = tracks.map(track => ({
    ...track, provenance: { libraryAlbumSnapshot: { complete: true, total: 2 } },
  }));

  it("accepts Discogs Main as a primary release and track credit only with the option on", () => {
    const musicBrainz = album("musicbrainz");
    const creditedTracks = providerTracks.map(track => ({
      ...track, provenance: { ...track.provenance, artistCredits: discogs.credits },
    }));
    const typedDiscogs = { ...discogs, primaryType: "Album" };
    expect(possibleReleaseEdition(musicBrainz, discogs, relaxed)).toBe(true);
    expect(sameReleaseEdition(musicBrainz, tracks, discogs, creditedTracks, relaxed)).toBe(true);
    expect(sameReleaseEdition(musicBrainz, tracks, typedDiscogs, creditedTracks, relaxed)).toBe(true);
    expect(possibleReleaseEdition(musicBrainz, discogs, strict)).toBe(false);
    expect(sameReleaseEdition(musicBrainz, tracks, typedDiscogs, creditedTracks, strict)).toBe(false);
    const nonDiscogsMain = { ...album("spotify"), credits: discogs.credits };
    expect(possibleReleaseEdition(musicBrainz, nonDiscogsMain, relaxed)).toBe(false);
  });

  it.each([null, undefined, "", "   "])("treats only an absent type as unspecified (%j)", primaryType => {
    const ep = { ...album("musicbrainz"), primaryType: " EP " };
    const bandcamp = { ...album("bandcamp"), primaryType, format: "Album" };
    expect(possibleReleaseEdition(ep, bandcamp, relaxed)).toBe(true);
    expect(sameReleaseEdition(ep, tracks, bandcamp, tracks, relaxed)).toBe(true);
    expect(sameReleaseEdition(ep, tracks, bandcamp, [tracks[0], { ...tracks[1], version: "Live" }], relaxed)).toBe(false);
    expect(possibleReleaseEdition(ep, bandcamp, strict)).toBe(false);
    expect(possibleReleaseEdition(bandcamp, { ...discogs, trackCount: 2 }, relaxed)).toBe(true);
    expect(possibleReleaseEdition({ ...ep, primaryType: "Compilation" }, bandcamp, relaxed)).toBe(false);
    expect(possibleReleaseEdition({ ...ep, primaryType: "Other" }, bandcamp, relaxed)).toBe(false);
    expect(possibleReleaseEdition({ ...ep, primaryType: "Broadcast" }, bandcamp, relaxed)).toBe(false);
  });

  it.each([strict, relaxed])("retains type, count, role and ordered track safeguards (%o)", options => {
    const musicBrainz = album("musicbrainz");
    const studio = { ...album("discogs"), primaryType: null };
    expect(possibleReleaseEdition(musicBrainz, { ...studio, primaryType: "EP" }, options)).toBe(false);
    expect(possibleReleaseEdition(musicBrainz, { ...studio, trackCount: 3 }, options)).toBe(false);
    expect(possibleReleaseEdition(musicBrainz, { ...studio, trackCount: 1 }, options)).toBe(false);
    for (const role of ["Appearance", "TrackAppearance", "Remix", "Producer"]) {
      expect(possibleReleaseEdition(musicBrainz, { ...studio, credits: [{ ...studio.credits[0], role }] }, options)).toBe(false);
    }
    expect(sameReleaseEdition(musicBrainz, tracks, studio, tracks.slice(0, 1), options)).toBe(false);
    expect(sameReleaseEdition(musicBrainz, [{ ...tracks[0], version: "Live" }, tracks[1]], studio, tracks, options)).toBe(false);
    const live = [tracks[0], { ...tracks[1], durationSeconds: tracks[1].durationSeconds! + 2.1 }];
    expect(sameReleaseEdition(musicBrainz, live, studio, tracks, options)).toBe(false);
    const unverified = providerTracks.map(track => ({
      ...track, provenance: { libraryAlbumSnapshot: { complete: false, total: 2 } },
    }));
    expect(sameReleaseEdition(musicBrainz, tracks, discogs, unverified, options)).toBe(false);
  });

  it("generates only compatible title/type buckets and stays correct when the option changes", () => {
    const lp = album("musicbrainz");
    const alt = album("spotify");
    const ep = { ...album("youtube-music"), primaryType: "EP" };
    const bandcamp = { ...album("bandcamp"), primaryType: "  " };
    const compilation = { ...album("monochrome"), primaryType: "Compilation" };
    const unrelated = { ...alt, title: "Another Title" };
    const items = [lp, discogs, alt, compilation, ep, bandcamp, unrelated];
    expect(releaseEditionBucket(discogs, strict)).toBeNull();
    expect(releaseEditionBucket(discogs, relaxed)).toEqual({ title: "el bueno y el malo", type: "" });
    expect(releaseEditionBucket(discogs, strict)).toBeNull();
    expect([...releaseEditionCandidatePairs(items, strict)]).toEqual([[lp, alt]]);
    expect([...releaseEditionCandidatePairs(items, relaxed)]).toEqual([
      [lp, discogs], [lp, alt], [discogs, alt], [discogs, ep],
      [lp, bandcamp], [discogs, bandcamp], [alt, bandcamp], [ep, bandcamp],
    ]);
  });

  it("keeps an unspecified chain from joining conflicting known types", () => {
    const lp = album("musicbrainz");
    const alt = album("spotify");
    const ep = { ...album("youtube-music"), primaryType: "EP" };
    const bandcamp = { ...album("bandcamp"), primaryType: null };
    const pairs = [[lp, alt], [lp, discogs], [discogs, bandcamp], [bandcamp, ep]] as const;
    expect(filterConflictingReleaseEditionPairs(pairs.slice(0, 3), relaxed)).toEqual(pairs.slice(0, 3));
    expect(filterConflictingReleaseEditionPairs(pairs, relaxed)).toEqual([[lp, alt]]);
    expect(filterConflictingReleaseEditionPairs(pairs.slice(0, 2), relaxed, [[discogs, ep]])).toEqual([[lp, alt]]);
  });
});
