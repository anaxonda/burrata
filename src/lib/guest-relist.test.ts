import { describe, expect, it, vi } from "vitest";
import { GUEST_RELIST_RETRY_MS, guestRelist } from "./guest-relist";
import type { Track } from "./types";

const song = { id: "soundcloud:1", provider: "soundcloud", title: "Song", artist: "Artist" } as Track;
const signal = new AbortController().signal;

describe("guestRelist", () => {
  it("searches by artist and title once at a time, again after a later refusal", async () => {
    const call = vi.fn(async () => ({ results: [{ track: { ...song, id: "soundcloud:2" } }, { track: song }] }));
    const relist = guestRelist(call);
    expect(await Promise.all([relist(song, signal), relist(song, signal)])).toEqual([true, true]);
    expect(call).toHaveBeenCalledTimes(1);
    expect(await relist(song, signal)).toBe(true);
    expect(call).toHaveBeenCalledTimes(2);
    expect(call).toHaveBeenCalledWith("search_source", { query: "Artist Song", sourceIds: ["soundcloud"], kinds: ["track"] }, signal);
  });

  it("asks for the concert or the album a song came from", async () => {
    const call = vi.fn(async () => ({ tracks: [] }));
    const relist = guestRelist(call);
    await relist({ ...song, id: "relisten:a", provider: "relisten", provenance: { concert: { artistId: "a", showId: "s", date: "1977-05-08" } } } as unknown as Track, signal);
    expect(call).toHaveBeenLastCalledWith("get_live_show", { artistId: "a", showId: "s", date: "1977-05-08" }, signal);
    await relist({ ...song, id: "catalog:discogs:1", provider: "catalog", album: "Album", provenance: { catalogProvider: "discogs", sourceUrl: "https://www.discogs.com/release/42" } } as unknown as Track, signal);
    expect(call).toHaveBeenLastCalledWith("get_release_tracks", {
      release: { release: { provider: "discogs", id: "42" }, title: "Album", sourceUrl: "https://www.discogs.com/release/42", credits: [] },
    }, signal);
  });

  it("forgets a failure after ten minutes", async () => {
    let time = 0;
    const call = vi.fn().mockRejectedValueOnce(new Error("refused")).mockResolvedValue({ results: [{ track: song }] });
    const relist = guestRelist(call, () => time);
    expect(await relist(song, signal)).toBe(false);
    expect(await relist(song, signal)).toBe(false);
    expect(call).toHaveBeenCalledTimes(1);
    time = GUEST_RELIST_RETRY_MS;
    expect(await relist(song, signal)).toBe(true);
  });

  it("asks nothing for a source guests cannot look in", async () => {
    const call = vi.fn();
    expect(await guestRelist(call)({ ...song, provider: "jellyfin" }, signal)).toBe(false);
    expect(call).not.toHaveBeenCalled();
  });
});
