import { describe, expect, it, vi } from "vitest";
import { albumKey, findPlayingCover, isCompilationAlbum, matchingAlbumCover } from "./playing-cover";
import type { Track } from "./types";
import type { ArtistReleaseRef } from "./artist-types";

const track = (extra: Partial<Track> = {}) => ({ id: "jellyfin:a.b", title: "Please Please Please", artist: "The Smiths", album: "Soundtrack - Pretty in Pink", provider: "jellyfin", providerId: "b", ...extra }) as Track;
const release = (title: string, credit: string, url: string) => ({ title, credits: [{ name: credit, role: "Artist", sourceUrl: "" }], artworkUrls: [url], sourceUrl: "", tracks: [], release: { provider: "spotify", id: "x" } }) as unknown as ArtistReleaseRef;

describe("soundtrack and compilation cover finder", () => {
  it("normalizes soundtrack album titles", () => {
    const expected = albumKey("Pretty in Pink");
    for (const title of ["Soundtrack - Pretty in Pink", "Pretty in Pink (Original Motion Picture Soundtrack)", "Pretty in Pink OST", "Music from the Motion Picture Pretty in Pink", "Pretty in Pink - Original Soundtrack"]) expect(albumKey(title)).toBe(expected);
    expect(albumKey("Soundtrack")).toBe("soundtrack");
    expect(isCompilationAlbum("Soundtrack - X")).toBe(true);
    expect(isCompilationAlbum("Plain Album", "Various Artists")).toBe(true);
    expect(isCompilationAlbum("Plain Album", "The Smiths")).toBe(false);
  });
  it("accepts Various Artists credit only for compilations", () => {
    const items = [release("Pretty in Pink (Original Motion Picture Soundtrack)", "Various Artists", "https://img.test/pink.jpg")];
    expect(matchingAlbumCover(items, "The Smiths", "Soundtrack - Pretty in Pink", { compilation: true })).toBe("https://img.test/pink.jpg");
    expect(matchingAlbumCover(items, "The Smiths", "Soundtrack - Pretty in Pink")).toBeNull();
    expect(matchingAlbumCover(items, "The Smiths", "Other Movie", { compilation: true })).toBeNull();
  });
  it("falls back to the soundtrack album search when the server has no cover", async () => {
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "get_cached_track_album") return null;
      if (command === "search_albums") return { items: args?.query === "pretty in pink" ? [release("Pretty in Pink (Original Motion Picture Soundtrack)", "Various Artists", "https://img.test/pink.jpg")] : [] };
      throw new Error(command);
    });
    expect(await findPlayingCover(track(), null, call as never)).toBe("https://img.test/pink.jpg");
  });
  it("uses the exact recording search last, and shows nothing for mismatches", async () => {
    const hit = vi.fn(async (command: string) => command === "lookup_recording_artwork" ? "https://cdn.test/rec.jpg" : command === "search_albums" ? { items: [] } : null);
    expect(await findPlayingCover(track(), null, hit as never)).toBe("https://cdn.test/rec.jpg");
    expect(hit).toHaveBeenCalledWith("lookup_recording_artwork", { artist: "The Smiths", title: "Please Please Please" });
    const miss = vi.fn(async (command: string) => command === "search_albums" ? { items: [release("Other Album", "Someone Else", "https://img.test/x.jpg")] } : null);
    expect(await findPlayingCover(track(), null, miss as never)).toBeNull();
  });
});

it("skips a failed edition in the source and catalog before using a video thumbnail", async () => {
  const releaseId = "00000000-0000-4000-8000-000000000001";
  const releaseGroupId = "00000000-0000-4000-8000-000000000002";
  const artworkUrl = `https://coverartarchive.org/release/${releaseId}/front-250`;
  const song = track({ provider: "musicbrainz", artworkUrl, provenance: { releaseId, releaseGroupId, audioCandidate: { artworkUrl } } });
  const call = vi.fn();
  expect(await findPlayingCover(song, { provider: "youtube", artworkUrl: "https://i.ytimg.com/vi/test/hqdefault.jpg" } as never, call))
    .toBe(`https://coverartarchive.org/release-group/${releaseGroupId}/front-250`);
  expect(call).not.toHaveBeenCalled();
});

it("skips the same dead address in cached and searched album results", async () => {
  const artworkUrl = "https://img.test/dead.jpg";
  const dead = release("Pretty in Pink", "The Smiths", artworkUrl);
  const sibling = release("Pretty in Pink", "The Smiths", "https://img.test/sibling.jpg");
  const call = vi.fn(async (command: string) => command === "get_cached_track_album"
    ? { destination: { release: dead } } : { items: [dead, sibling] });
  expect(await findPlayingCover(track({ artworkUrl }), null, call as never)).toBe("https://img.test/sibling.jpg");
});
