import { describe, expect, it, vi } from "vitest";
import { GuestPersonal, type VisibleRecords } from "./guest-personal";
import { GuestStore, storedTrack } from "./guest-store";
import { HttpTransport } from "./http-transport";
import type { Track } from "./types";

const memory = (limit = Infinity) => {
  const map = new Map<string, string>();
  return {
    map,
    get length() { return map.size; },
    key: (index: number) => [...map.keys()][index] ?? null,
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
/** The host that shares everything it is asked about. */
const all: VisibleRecords = async (ids) => ({ visible: ids, tracks: [] });
function setup(storage = memory(), visible = all) {
  let time = Date.parse("2026-01-01T12:00:00Z");
  const store = new GuestStore(storage, "guest", () => (time += 86_400_000));
  return { storage, store, personal: new GuestPersonal(store, visible) };
}
const history = (personal: GuestPersonal, options: Record<string, unknown> = {}) =>
  personal.run("search_playback_history", { options }) as Promise<Page>;
const titles = (page: Page) => page.items.map((item) => item.track.title);

describe("a web guest's own history and likes", () => {
  it("filters, sorts and pages history as the page asks", async () => {
    const { store, personal } = setup();
    store.recordPlay(song("b", { title: "Bravo", durationSeconds: 100 }));
    store.recordPlay(song("a", { title: "Alpha", durationSeconds: 300 }));
    store.recordPlay(song("r", { title: "Charlie", provider: "radio", provenance: { stationId: "rb:1" } }));
    expect(titles(await history(personal))).toEqual(["Charlie", "Alpha", "Bravo"]);
    expect(titles(await history(personal, { sort: "oldest" }))).toEqual(["Bravo", "Alpha", "Charlie"]);
    expect(titles(await history(personal, { sortField: "title", direction: "asc" }))).toEqual(["Alpha", "Bravo", "Charlie"]);
    expect(titles(await history(personal, { query: "brav" }))).toEqual(["Bravo"]);
    expect(titles(await history(personal, { provider: "non-radio" }))).toEqual(["Alpha", "Bravo"]);
    expect(titles(await history(personal, { provider: "radio", stationId: "rb:1" }))).toEqual(["Charlie"]);
    expect(titles(await history(personal, { minDurationSeconds: 200 }))).toEqual(["Alpha"]);
    expect(titles(await history(personal, { from: "2026-01-03T00:00:00Z", to: "2026-01-03T23:59:59Z" }))).toEqual(["Alpha"]);
    const first = await history(personal, { limit: 2 });
    expect([first.total, first.hasMore]).toEqual([3, true]);
    expect(titles(await history(personal, { limit: 2, offset: 2 }))).toEqual(["Bravo"]);
    await personal.run("remove_playback_history_entry", { sessionId: first.items[0].sessionId });
    expect((await history(personal)).total).toBe(2);
    await personal.run("set_favorite", { track: song("a"), value: true });
    await personal.run("clear_playback_history", {});
    expect((await history(personal)).total).toBe(0);
    expect(await personal.run("list_favorite_track_ids", {})).toEqual(["a"]);
  });

  it("checks visibility only for matching snapshots and plays needing host text", async () => {
    const storage = memory();
    const sessionId = "guest-000000000000001-old";
    storage.setItem(`burrata.guest.v3.guest.play.${sessionId}`, JSON.stringify({ trackId: "old", playedAt: 1, sessionId }));
    const visible = vi.fn(async (ids: string[]) => ({
      visible: ids.filter(id => id !== "hidden"),
      tracks: [song("old", { title: "Match from host" })],
    }));
    const { store, personal } = setup(storage, visible);
    store.recordPlay(song("skip"));
    store.recordPlay(song("hidden", { title: "Match hidden" }));
    store.recordPlay(song("allowed", { title: "Match saved" }));
    const page = await history(personal, { query: "match", limit: 1 });
    expect(visible).toHaveBeenCalledWith(["allowed", "hidden", "old"]);
    expect(titles(page)).toEqual(["Match saved"]);
    expect(page).toMatchObject({ total: 2, hasMore: true });
    expect(titles(await history(personal, { query: "host" }))).toEqual(["Match from host"]);
  });

  it("answers Liked Songs as a track list", async () => {
    const { personal } = setup();
    for (const [id, title] of [["2", "Two"], ["1", "One"]]) await personal.run("set_favorite", { track: song(id, { title }), value: true });
    const page = (args: Record<string, unknown>) => personal.run("list_tracks_page", { view: "favorites", ...args }) as Promise<{ tracks: Track[]; total: number }>;
    expect((await page({ sortField: "sourceOrder", direction: "asc" })).tracks.map((t) => [t.title, t.favorite])).toEqual([["Two", true], ["One", true]]);
    expect((await page({ sortField: "sourceOrder", direction: "desc" })).tracks.map((t) => t.title)).toEqual(["One", "Two"]);
    expect(await page({ sortField: "title", direction: "asc", limit: 1 })).toMatchObject({ total: 2, tracks: [{ title: "One" }] });
    expect((await page({ query: "two" })).total).toBe(1);
    await personal.run("set_favorite", { track: song("2"), value: false });
    expect((await page({})).total).toBe(1);
    expect(personal.handles("list_tracks_page", { view: "library" })).toBe(false);
  });

  it("uses the same guest release range on paged Liked Songs and whole-list playback", async () => {
    const { store, personal } = setup(memory(), async ids => ({ visible: ids.filter(id => id !== "hidden"), tracks: [] }));
    store.setLiked(song("visible", { releaseDate: "1985-06" }), true);
    store.setLiked(song("hidden", { releaseDate: "1985-06" }), true);
    store.setLiked(song("undated", { recordingDate: "1985", provenance: { uploadDateIso: "1985-06-01" } }), true);
    store.setLiked(song("outside", { releaseDate: "1986" }), true);
    const options = { view: "favorites", releaseFrom: "1985", releaseTo: "1985" };
    const page = await personal.run("list_tracks_page", { ...options, limit: 1 });
    expect(page).toMatchObject({ total: 1, tracks: [{ id: "visible" }] });
    expect(await personal.run("list_tracks", options)).toEqual((page as { tracks: Track[] }).tracks);
    expect(await personal.run("list_tracks", { view: "favorites" })).toHaveLength(3);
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

  it("refuses a like it could not keep, in words", async () => {
    const { personal } = setup(memory(10));
    await expect(personal.run("set_favorite", { track: song("a"), value: true })).rejects.toThrow("the like was not saved");
    expect(await personal.run("list_favorite_track_ids", {})).toEqual([]);
  });

  it("hides what the guest may no longer hear and keeps it for when it may again", async () => {
    let shared = ["a", "local:old"];
    const storage = memory();
    storage.setItem("burrata.guest.v3.guest.play.guest-000000000000001-old", JSON.stringify({ trackId: "local:old", playedAt: 1, sessionId: "guest-000000000000001-old" }));
    for (const trackId of ["local:old", "local:gone"]) storage.setItem(`burrata.guest.v3.guest.like.${trackId}`, JSON.stringify({ trackId, likedAt: 1 }));
    const listed = song("local:old", { provider: "local", title: "From the host" });
    const host: VisibleRecords = async (ids) => ({ visible: ids.filter((id) => shared.includes(id)), tracks: shared.includes("local:old") ? [listed] : [] });
    const { store, personal } = setup(storage, host);
    for (const id of ["a", "b"]) { store.recordPlay(song(id)); store.setLiked(song(id), true); }
    expect(titles(await history(personal))).toEqual(["Song a", "From the host"]);
    expect(await personal.run("list_favorite_track_ids", {})).toEqual(["local:old", "a"]);
    shared = [];
    expect(await history(personal)).toEqual({ items: [], total: 0, hasMore: false });
    expect(await personal.run("list_favorite_track_ids", {})).toEqual([]);
    expect(await personal.run("list_tracks", { view: "favorites" })).toEqual([]);
    expect(store.history()).toHaveLength(3);
    expect(store.likes()).toHaveLength(4);
    shared = ["a", "b", "local:old"];
    expect(titles(await history(personal))).toEqual(["Song b", "Song a", "From the host"]);
    // Clearing removes the hidden ones too.
    shared = [];
    await personal.run("clear_playback_history", {});
    expect(store.history()).toEqual([]);
  });

  it("shows nothing when the host cannot be asked", async () => {
    const { store, personal } = setup(memory(), async () => { throw new Error("away"); });
    store.recordPlay(song("a"));
    await expect(history(personal)).rejects.toThrow("away");
  });

  it("asks the host about no more than 500 songs at a time", async () => {
    const asked: number[] = [];
    const { store, personal } = setup(memory(), async (ids) => { asked.push(ids.length); return { visible: ids, tracks: [] }; });
    for (let i = 0; i < 501; i++) store.setLiked(song(`t${i}`), true);
    expect(await personal.run("list_favorite_track_ids", {})).toHaveLength(501);
    expect(asked).toEqual([500, 1]);
  });

  it("never sends an unbound legacy id to the first host after upgrade", async () => {
    const storage = memory();
    const legacy = JSON.stringify({ version: 1, history: [{ trackId: "a", playedAt: 1 }], likes: ["a"], queue: [], notes: [] });
    storage.setItem("burrata.guest.v1", legacy);
    const fetch = vi.fn(async () => Response.json({ visible: ["a"], tracks: [song("a")] }));
    const http = new HttpTransport({ guest: true, fetch });
    http.setGuestPersonal(new GuestPersonal(new GuestStore(storage, "B"), ids => http.visibleRecords(ids)));
    expect(await http.call("search_playback_history")).toMatchObject({ items: [], total: 0 });
    expect(await http.call("list_favorite_track_ids")).toEqual([]);
    await http.call("clear_playback_history");
    await http.call("set_favorite", { track: song("a"), value: false });
    expect(fetch).not.toHaveBeenCalled();
    expect(storage.getItem("burrata.guest.v1")).toBe(legacy);
  });

  it("keeps each scoped id-only occurrence on its first sorted read", async () => {
    const storage = memory();
    for (const playedAt of [1, 2]) {
      const sessionId = `old-${playedAt}`;
      storage.setItem(`burrata.guest.v3.guest.play.${sessionId}`, JSON.stringify({ trackId: "a", playedAt, sessionId }));
    }
    const { personal } = setup(storage, async ids => ({ visible: ids, tracks: [song("a")] }));
    const page = await history(personal, { sort: "oldest" });
    expect(page.items.map(row => [row.sessionId, Date.parse(row.playedAt)])).toEqual([["old-1", 1], ["old-2", 2]]);
  });

  it("does not reuse an outstanding visibility answer across grants", async () => {
    const { store } = setup();
    store.setLiked(song("a"), true);
    let finish!: (response: Response) => void;
    const old = new Promise<Response>(resolve => { finish = resolve; });
    const fetch = vi.fn(async () => Response.json({ visible: [], tracks: [] })).mockReturnValueOnce(old);
    const http = new HttpTransport({ guest: true, fetch });
    http.setGuestPersonal(new GuestPersonal(store, ids => http.visibleRecords(ids)));
    const page = () => http.call("list_tracks_page", { view: "favorites" });
    const first = page();
    const play = http.call("list_tracks", { view: "favorites" });
    http.guestPermissionsChanged();
    expect(await page()).toEqual({ tracks: [], total: 0 });
    finish(Response.json({ visible: ["a"], tracks: [] }));
    expect(await first).toEqual({ tracks: [], total: 0 });
    expect(await play).toEqual([]);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("shares one batch sequence per refresh and recovers after offline and busy responses", async () => {
    const { store } = setup();
    const sizes: number[] = [];
    let status = 200;
    const http = new HttpTransport({ guest: true, fetch: async (url, init) => {
      expect(String(url)).toContain("/v1/web/records/visible");
      expect(init?.signal).toBeTruthy();
      const ids = JSON.parse(String(init?.body)).trackIds as string[];
      sizes.push(ids.length);
      if (!status) throw new TypeError("offline");
      return Response.json({ visible: ids, tracks: [] }, { status });
    } });
    http.setGuestPersonal(new GuestPersonal(store, ids => http.visibleRecords(ids)));
    for (let i = 0; i < 1501; i++) await http.call("set_favorite", { track: song(String(i)), value: true });
    expect(sizes).toEqual([]);
    const read = () => Promise.all([http.call("list_favorite_track_ids"), http.call("list_tracks_page", { view: "favorites" })]);
    expect(await read()).toMatchObject([expect.any(Array), { total: 1501 }]);
    expect(sizes).toEqual([500, 500, 500, 1]);
    for (status of [0, 503]) await expect(read()).rejects.toThrow();
    status = 200;
    expect((await read())[0]).toHaveLength(1501);
    expect(sizes).toEqual([500, 500, 500, 1, 500, 500, 500, 500, 500, 1]);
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
