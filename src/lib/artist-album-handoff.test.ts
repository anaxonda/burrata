import { expect, it, vi } from "vitest";
import { readAlbumHandoff, spotifyAlbumHandoff } from "./artist-album-handoff";
import type { ArtistReleaseRef } from "./artist-types";
import type { Track } from "./types";

const id = "0123456789012345678901";
const release: ArtistReleaseRef = {
  release: { provider: "spotify", id }, title: "Fixture album", credits: [{ name: "Fixture artist", role: "artist", sourceUrl: "" }],
  sourceUrl: `https://open.spotify.com/album/${id}`, tracks: [], trackCount: 1,
};
const tracks: Track[] = [{
  id: "spotify:one", provider: "spotify", providerId: "one", title: "Opening track",
  artist: "Fixture artist", sourceUrl: "", favorite: false, provenance: {},
}];

it("uses an exact preview result without a second read", async () => {
  const read = vi.fn(async () => []);
  expect(await readAlbumHandoff(Promise.resolve(tracks), read)).toBe(tracks);
  expect(read).not.toHaveBeenCalled();
});

it("retains the regular loader for direct entry and an empty preview", async () => {
  const read = vi.fn(async () => tracks);
  expect(await readAlbumHandoff(undefined, read)).toBe(tracks);
  expect(await readAlbumHandoff(Promise.resolve([]), read)).toBe(tracks);
  expect(read).toHaveBeenCalledTimes(2);
});

it("gives Spotify's existing album view the album identity and ordered tracks from a complete preview", () => {
  const page = spotifyAlbumHandoff({ release, tracks: Promise.resolve(tracks) }, tracks);
  expect(page).toMatchObject({ album: { id, title: release.title, artists: ["Fixture artist"], totalTracks: 1 },
    tracks, nextCursor: null, total: 1, complete: true });
});
