import { describe, expect, it, vi } from "vitest";
import { GuestPersonal } from "./guest-personal";
import { GuestStore, storedTrack } from "./guest-store";
import { HttpTransport } from "./http-transport";
import type { Track } from "./types";

const memory = (limit = Infinity) => {
  const map = new Map<string, string>();
  return {
    map,
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { if (value.length > limit) throw new DOMException("full", "QuotaExceededError"); map.set(key, value); },
    removeItem: (key: string) => void map.delete(key),
  };
};
const song = (id: string, extra: Partial<Track> = {}): Track => ({
  id, provider: "youtube", providerId: id, sourceUrl: `https://www.youtube.com/watch?v=${id}`,
  artist: "Artist", title: `Song ${id}`, favorite: false, provenance: {}, ...extra,
});
type Page = { items: { sessionId: string; playedAt: string; track: Track }[]; total: number; hasMore: boolean };
function setup(storage = memory()) {
  let time = Date.parse("2026-01-01T12:00:00Z");
  const store = new GuestStore(storage, () => (time += 86_400_000));
  return { storage, store, personal: new GuestPersonal(store) };
}
const history = (personal: GuestPersonal, options: Record<string, unknown> = {}) =>
  personal.run("search_playback_history", { options }) as Page;
const titles = (page: Page) => page.items.map((item) => item.track.title);

describe("a web guest's own history and likes", () => {
  it("filters, sorts and pages history as the page asks", () => {
    const { store, personal } = setup();
    store.recordPlay(song("b", { title: "Bravo", durationSeconds: 100 }));
    store.recordPlay(song("a", { title: "Alpha", durationSeconds: 300 }));
    store.recordPlay(song("r", { title: "Charlie", provider: "radio", provenance: { stationId: "rb:1" } }));
    expect(titles(history(personal))).toEqual(["Charlie", "Alpha", "Bravo"]);
    expect(titles(history(personal, { sort: "oldest" }))).toEqual(["Bravo", "Alpha", "Charlie"]);
    expect(titles(history(personal, { sortField: "title", direction: "asc" }))).toEqual(["Alpha", "Bravo", "Charlie"]);
    expect(titles(history(personal, { query: "brav" }))).toEqual(["Bravo"]);
    expect(titles(history(personal, { provider: "non-radio" }))).toEqual(["Alpha", "Bravo"]);
    expect(titles(history(personal, { provider: "radio", stationId: "rb:1" }))).toEqual(["Charlie"]);
    expect(titles(history(personal, { minDurationSeconds: 200 }))).toEqual(["Alpha"]);
    expect(titles(history(personal, { from: "2026-01-03T00:00:00Z", to: "2026-01-03T23:59:59Z" }))).toEqual(["Alpha"]);
    const first = history(personal, { limit: 2 });
    expect([first.total, first.hasMore]).toEqual([3, true]);
    expect(titles(history(personal, { limit: 2, offset: 2 }))).toEqual(["Bravo"]);
    personal.run("remove_playback_history_entry", { sessionId: first.items[0].sessionId });
    expect(history(personal).total).toBe(2);
    personal.run("set_favorite", { track: song("a"), value: true });
    personal.run("clear_playback_history", {});
    expect(history(personal).total).toBe(0);
    expect(personal.run("list_favorite_track_ids", {})).toEqual(["a"]);
  });

  it("answers Liked Songs as a track list", () => {
    const { personal } = setup();
    for (const [id, title] of [["2", "Two"], ["1", "One"]]) personal.run("set_favorite", { track: song(id, { title }), value: true });
    const page = (args: Record<string, unknown>) => personal.run("list_tracks_page", { view: "favorites", ...args }) as { tracks: Track[]; total: number };
    expect(page({ sortField: "sourceOrder", direction: "asc" }).tracks.map((t) => [t.title, t.favorite])).toEqual([["Two", true], ["One", true]]);
    expect(page({ sortField: "sourceOrder", direction: "desc" }).tracks.map((t) => t.title)).toEqual(["One", "Two"]);
    expect(page({ sortField: "title", direction: "asc", limit: 1 })).toMatchObject({ total: 2, tracks: [{ title: "One" }] });
    expect(page({ query: "two" }).total).toBe(1);
    personal.run("set_favorite", { track: song("2"), value: false });
    expect(page({}).total).toBe(1);
    expect(personal.handles("list_tracks_page", { view: "library" })).toBe(false);
  });

  it("keeps no signed links, logins or file paths", () => {
    const kept = storedTrack(song("x", {
      artworkUrl: "/v1/assets/artwork?key=a&sig=s", sourceUrl: "https://user:pw@example.test/a",
      previewUrl: "https://cdn.test/a?token=1", localPath: "/home/someone/a.mp3",
      provenance: { viewCount: 3, accessToken: "s3cret", filePath: "C:\\a", cover: "https://media.test/rest/getCoverArt?u=a&t=b", note: "/v1/stream/x?sig=1", artistCredits: [{ name: "A" }] },
    }));
    expect(kept).not.toHaveProperty("previewUrl");
    expect(kept).not.toHaveProperty("localPath");
    expect(kept).not.toHaveProperty("artworkUrl");
    expect(kept.sourceUrl).toBe("");
    expect(kept.provenance).toEqual({ viewCount: 3, artistCredits: [{ name: "A" }] });
    for (const artworkUrl of ["https://i.ytimg.com/vi/x/hq.jpg", "asset:abc:def"]) expect(storedTrack(song("x", { artworkUrl })).artworkUrl).toBe(artworkUrl);
    expect(storedTrack(song("x")).sourceUrl).toBe("https://www.youtube.com/watch?v=x");
  });

  it("hides records without song details and never fails when storage is full or blocked", () => {
    const storage = memory();
    storage.map.set("burrata.guest.v1", JSON.stringify({ version: 1, history: [{ trackId: "old", playedAt: 1 }], likes: ["old"] }));
    const { personal } = setup(storage);
    expect(history(personal).total).toBe(0);
    expect(personal.run("list_favorite_track_ids", {})).toEqual([]);

    const full = setup(memory(10));
    expect(() => { full.store.recordPlay(song("a")); full.store.setLiked(song("a"), true); full.store.clearHistory(); }).not.toThrow();
    expect(history(full.personal).total).toBe(0);
    const blocked = new GuestStore({ getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); }, removeItem: () => {} });
    expect(() => blocked.recordPlay(song("a"))).not.toThrow();
    expect(new GuestPersonal(blocked).run("list_favorite_track_ids", {})).toEqual([]);
  });

  it("keeps what another tab wrote", () => {
    const storage = memory();
    const one = setup(storage), two = setup(storage);
    one.store.recordPlay(song("a"));
    two.store.setLiked(song("b"), true);
    one.store.setLiked(song("c"), true);
    two.store.recordPlay(song("d"));
    expect(history(one.personal).total).toBe(2);
    expect(one.personal.run("list_favorite_track_ids", {})).toEqual(["b", "c"]);
  });

  it("answers on a guest page without any request to the server, and only there", async () => {
    const fetch = vi.fn(async () => Response.json({ structuredContent: { result: {} } }));
    const guest = new HttpTransport({ guest: true, fetch });
    guest.setGuestPersonal(setup().personal);
    await guest.call("set_favorite", { track: song("a"), value: true });
    expect(await guest.call("list_favorite_track_ids")).toEqual(["a"]);
    await guest.call("search_playback_history", { options: {} });
    await guest.call("list_tracks_page", { view: "favorites" });
    await guest.call("clear_playback_history");
    expect(guest.supports("clear_playback_history")).toBe(true);
    expect(fetch).not.toHaveBeenCalled();
    const owner = new HttpTransport({ fetch });
    owner.setGuestPersonal(setup().personal);
    await owner.call("list_favorite_track_ids");
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(owner.supports("clear_playback_history")).toBe(false);
  });
});
