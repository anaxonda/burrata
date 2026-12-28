import { describe, expect, it, vi } from "vitest";
import { exactSpotifyArtistCandidates, resolveSpotifyTrackCredits, savedAlbumArtistRef, trackCreditArtistRef } from "./artist-navigation";
import { bandcampReleaseArtist } from "./artist-catalog";
import type { Track } from "./types";

const trackId = "1111111111111111111111";
const wanted = "2222222222222222222222";
const namesake = "3333333333333333333333";
const track = {
  id: `spotify:${trackId}`, provider: "spotify", providerId: trackId,
  sourceUrl: `https://open.spotify.com/track/${trackId}`,
  artist: "Gipsy Kings", title: "La Rumba de Nicolas", favorite: false, provenance: {},
} satisfies Track;
const verifiedCredits = {
  provider: "spotify", providerId: trackId, artistCount: 1,
  artists: [{ provider: "spotify", id: wanted, name: track.artist }],
};
const namesakes = [namesake, wanted].map(id => ({
  id: `spotify:artist:${id}`, sourceId: "spotify", kind: "artist", title: track.artist,
}));

describe("artist navigation", () => {
  it("accepts exact Bandcamp release links without accepting lookalikes or credentials", () => {
    const origin = { provider: "bandcamp", id: "https://fixture-label.bandcamp.com" };
    for (const kind of ["track", "album"]) {
      expect(bandcampReleaseArtist(`${origin.id}/${kind}/fixture`)).toEqual(origin);
    }
    for (const url of [
      "https://fixture-label.bandcamp.com:443/track/fixture",
      "https://fixture-label.bandcamp.com/track/a/../fixture",
      "https://fixture-label.bandcamp.com/track/fixture?",
      "https://fixture-label.bandcamp.com/track/fixture#",
      "https://fixture-label.bandcamp.com@other.example/track/fixture",
      "https://fixture-label.bandcamp.com.other.example/track/fixture",
      "https://fixture-label.bandcamp.com/music",
    ]) expect(bandcampReleaseArtist(url)).toBeNull();
  });

  it("uses the exact track credit even when the artist name has two Spotify identities", async () => {
    expect(exactSpotifyArtistCandidates(namesakes, track.artist).map(artist => artist.id)).toEqual([namesake, wanted]);
    const readTrack = vi.fn(async () => ({ ...track, provenance: { catalog: verifiedCredits } }));
    const choices = await resolveSpotifyTrackCredits(track, readTrack);
    expect(readTrack).toHaveBeenCalledExactlyOnceWith(track);
    expect(choices.map(artist => artist.id)).toEqual([wanted]);
  });

  it("uses matching cached navigation credits and rejects a changed saved name", async () => {
    const cached = { ...track, provenance: { spotifyNavigationCredits: verifiedCredits } };
    const readTrack = vi.fn(async () => cached);
    expect((await resolveSpotifyTrackCredits(cached, readTrack)).map(artist => artist.id)).toEqual([wanted]);
    expect(readTrack).not.toHaveBeenCalled();
    expect(await resolveSpotifyTrackCredits({ ...track, artist: "Different Artist" }, readTrack)).toEqual([]);
    expect(savedAlbumArtistRef(track.artist, [cached], [])?.id).toBe(wanted);
    expect(savedAlbumArtistRef("Different Artist", [cached], [])).toBeNull();
  });
});

it("uses only complete track-bound structured playlist credits without fetching Spotify", async () => {
  const maria = { name: "Maria Arnal", providerId: "05l58aTZztZhHZPKDpboWm", provenance: "remoteProviderStructuredCredits" };
  const guest = { ...maria, name: "Guest", providerId: wanted };
  const provenance = { remotePlaylist: true, artistCredits: [maria] };
  const row = { ...track, artist: maria.name, provenance };
  const read = vi.fn(async () => track);
  expect(await resolveSpotifyTrackCredits(row, read)).toEqual([{ provider: "spotify", id: maria.providerId, name: maria.name }]);
  const duo = { ...row, artist: "Maria Arnal, Guest", provenance: { ...provenance, artistCredits: [maria, guest] } };
  expect((await resolveSpotifyTrackCredits(duo, read)).map(c => c.id)).toEqual([maria.providerId, wanted]);
  expect(read).not.toHaveBeenCalled();
  for (const invalid of [
    { ...row, provenance: { ...provenance, manualFields: { artistCredits: true } } },
    { ...row, provenance: { ...provenance, artistCredits: [{ ...maria, role: "Composer" }] } },
    { ...row, id: track.id + "x" }, { ...duo, artist: "Guest, Maria Arnal" }, { ...duo, provenance },
    ...[{ remotePlaylist: false }, { manualFields: { artist: true } }, { catalog: verifiedCredits },
      ...[{ providerId: "bad" }, { provenance: "unknown" }, { provider: "other" }].map(change => ({ artistCredits: [{ ...maria, ...change }] })),
    ].map(change => ({ ...row, provenance: { ...provenance, ...change } })),
  ]) {
    read.mockClear();
    expect(await resolveSpotifyTrackCredits(invalid, read)).toEqual([]);
    expect(read).toHaveBeenCalledWith(invalid);
  }
});

describe("the artist behind a credit", () => {
  const credited = (...names: string[]) => ({
    ...track, provider: "catalog",
    provenance: { catalog: { artists: names.map(name => ({ provider: "musicbrainz", id: name, name })) } },
  }) as Track;
  it("keeps names apart that differ in a letter-changing mark", () => {
    for (const [wantedName, other] of [["が", "か"], ["か", "が"], ["कला", "कल"], ["कल", "कला"], ["й", "и"], ["أمل", "امل"]] as const) {
      expect(trackCreditArtistRef(credited(other), wantedName), wantedName).toBeNull();
      expect(trackCreditArtistRef(credited(other, wantedName), wantedName)?.id).toBe(wantedName);
      expect(trackCreditArtistRef(credited(wantedName), wantedName.normalize("NFD"))?.id).toBe(wantedName);
    }
  });
  it("forgives a missing accent but prefers the name as it is written", () => {
    expect(trackCreditArtistRef(credited("Beyoncé"), "Beyonce")?.id).toBe("Beyoncé");
    expect(trackCreditArtistRef(credited("Ελλάδα"), "Ελλαδα")?.id).toBe("Ελλάδα");
    expect(trackCreditArtistRef(credited("Rosé", "Rose"), "Rose")?.id).toBe("Rose");
    expect(trackCreditArtistRef(credited("Rosé", "Rosè"), "Rose")).toBeNull();
  });
});
