import { describe, expect, it, vi } from "vitest";
import { guestRelist } from "./guest-relist";
import type { Track } from "./types";

const song = { id: "soundcloud:1", provider: "soundcloud", title: "Song", artist: "Artist" } as Track;
const signal = new AbortController().signal;

describe("guestRelist", () => {
  it("searches once by artist and title and accepts only the same song", async () => {
    const search = vi.fn(async () => ({ results: [{ track: { ...song, id: "soundcloud:2" } }, { track: song }] }));
    const relist = guestRelist(search);
    expect(await relist(song, signal)).toBe(true);
    expect(await relist(song, signal)).toBe(true);
    expect(search).toHaveBeenCalledTimes(1);
    expect(search).toHaveBeenCalledWith({ query: "Artist Song", sourceIds: ["soundcloud"], kinds: ["track"] }, signal);
  });

  it("says no for another song, a refused search and a source guests cannot search", async () => {
    expect(await guestRelist(async () => ({ results: [{ track: { ...song, id: "soundcloud:2" } }] }))(song, signal)).toBe(false);
    expect(await guestRelist(async () => { throw new Error("refused"); })(song, signal)).toBe(false);
    const search = vi.fn();
    expect(await guestRelist(search)({ ...song, provider: "jellyfin" }, signal)).toBe(false);
    expect(search).not.toHaveBeenCalled();
  });
});
