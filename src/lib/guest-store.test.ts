import { describe, expect, it, vi } from "vitest";
import { GuestStore, HISTORY_LIMIT, downloadToThisDevice, storedTrack } from "./guest-store";
import type { Track } from "./types";

const memory = (room = Infinity) => {
  const map = new Map<string, string>();
  return {
    map,
    get length() { return map.size; },
    key: (index: number) => [...map.keys()][index] ?? null,
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      const used = [...map].reduce((sum, [k, v]) => sum + (k === key ? 0 : v.length), 0);
      if (used + value.length > room) throw new DOMException("full", "QuotaExceededError");
      map.set(key, value);
    },
    removeItem: (key: string) => void map.delete(key),
  };
};

const song = (id: string, extra: Partial<Track> = {}): Track => ({
  id, provider: "youtube", providerId: id, sourceUrl: `https://www.youtube.com/watch?v=${id}`,
  artist: "Artist", title: `Song ${id}`, favorite: false, provenance: {}, ...extra,
});

describe("GuestStore", () => {
  it("keeps each guest's history and likes apart, also when clearing", () => {
    const storage = memory();
    let t = 1;
    const guest = (id: string) => new GuestStore(storage, id, () => t++);
    const first = guest("aaaa1111");
    first.recordPlay(song("a"));
    first.setLiked(song("a"), true);
    const second = guest("bbbb2222");
    expect([second.history(), second.likes(), second.isLiked("a")]).toEqual([[], [], false]);
    second.clearHistory();
    second.setLiked(song("a"), false);
    second.recordPlay(song("b"));
    second.setLiked(song("b"), true);
    second.clearHistory();
    expect(second.likes().map((like) => like.trackId)).toEqual(["b"]);
    // The first guest comes back: everything is as it was.
    const again = guest("aaaa1111");
    expect(again.history().map((play) => play.trackId)).toEqual(["a"]);
    expect(again.likes().map((like) => like.trackId)).toEqual(["a"]);
    // One identity is never a prefix of another.
    expect(guest("aaaa").history()).toEqual([]);
    expect(guest("aaaa1111.play").history()).toEqual([]);
  });

  it("leaves the record of older versions exactly as it was, and shows it to nobody", () => {
    const storage = memory();
    const old = JSON.stringify({ version: 1, queue: [], history: [{ trackId: "local:old", playedAt: 1 }, { trackId: "local:old", playedAt: 2 }], likes: ["local:liked"], notes: [] });
    storage.setItem("burrata.guest.v1", old);
    let store = new GuestStore(storage, "new");
    expect([store.history(), store.likes()]).toEqual([[], []]);
    store.recordPlay(song("a"));
    store.setLiked(song("a"), true);
    store = new GuestStore(storage, "new");
    store.clearHistory();
    expect(storage.getItem("burrata.guest.v1")).toBe(old);
    expect(store.likes()).toHaveLength(1);
  });

  it("loses nothing when two tabs write in turn", () => {
    const storage = memory();
    const one = new GuestStore(storage, "g"), two = new GuestStore(storage, "g");
    // Each write is its own key: neither writes back what it read before the other's change.
    const set = storage.setItem;
    let interrupted = false;
    storage.setItem = (key, value) => {
      if (!interrupted) { interrupted = true; two.recordPlay(song("b")); two.setLiked(song("b"), true); }
      set(key, value);
    };
    one.recordPlay(song("a"));
    one.setLiked(song("a"), true);
    expect(one.history()).toHaveLength(2);
    expect(one.likes()).toHaveLength(2);
  });

  it("keeps the newest plays within the limit", () => {
    let t = 1;
    const store = new GuestStore(memory(), "g", () => t++);
    for (let i = 0; i < HISTORY_LIMIT + 5; i++) store.recordPlay(song(`t${i}`));
    expect(store.history()).toHaveLength(HISTORY_LIMIT);
    expect(store.history()[0].trackId).toBe(`t${HISTORY_LIMIT + 4}`);
    expect(store.history().slice(-1)[0]!.trackId).toBe("t5");
  });

  it("gives up only as many old plays as a full storage needs, and says so", () => {
    let t = 1;
    const told: string[] = [];
    const size = (() => { const probe = memory(); new GuestStore(probe, "g").recordPlay(song("p0")); return [...probe.map.values()][0].length; })();
    const storage = memory(size * 4 + 100);
    storage.setItem("burrata.guest.v2.other.like.x", "x".repeat(size));
    const store = new GuestStore(storage, "g", () => t++, (message) => told.push(message));
    for (const id of ["p1", "p2", "p3"]) store.recordPlay(song(id));
    expect(told).toEqual([]);
    store.recordPlay(song("p4"));
    store.recordPlay(song("p5"));
    expect(store.history().map((play) => play.trackId)).toEqual(["p5", "p4", "p3"]);
    expect(store.setLiked(song("p5"), true)).toBe(true);
    expect(store.history().map((play) => play.trackId)).toEqual(["p5", "p4"]);
    expect(told).toEqual(["This browser's storage is full, so your oldest listening history is being removed."]);
    // Another guest's records are never given up.
    expect(storage.map.has("burrata.guest.v2.other.like.x")).toBe(true);
  });

  it("says when nothing can be kept, and never breaks playback", () => {
    const told: string[] = [];
    const store = new GuestStore(memory(10), "g", undefined, (message) => told.push(message));
    store.recordPlay(song("a"));
    store.recordPlay(song("b"));
    expect(store.setLiked(song("a"), true)).toBe(false);
    expect(told).toEqual(["This browser's storage is full or blocked, so your listening history is not being kept."]);
    const refuse = () => { throw new Error("blocked"); };
    const blocked = new GuestStore({ get length(): number { return refuse(); }, key: refuse, getItem: refuse, setItem: refuse, removeItem: refuse }, "g");
    expect(() => { blocked.recordPlay(song("a")); blocked.clearHistory(); blocked.setLiked(song("a"), false); }).not.toThrow();
    expect([blocked.history(), blocked.likes(), blocked.isLiked("a")]).toEqual([[], [], false]);
  });

  it("hands the link over only once the file is ready", async () => {
    const steps: string[] = [];
    const url = "/v1/stream/local:x/download?dev=d&exp=1&sig=s";
    const sign = vi.fn(async () => ({ downloadUrl: url }));
    const prepare = async (asked: string) => { await Promise.resolve(); steps.push(`ready ${asked}`); };
    const save = vi.fn((given: string) => { steps.push(`save ${given}`); });
    await downloadToThisDevice("local:x", { sign, prepare, save });
    expect(sign).toHaveBeenCalledWith("local:x");
    expect(steps).toEqual([`ready ${url}`, `save ${url}`]);
    await expect(downloadToThisDevice("y", { sign, save, prepare: async () => { throw new Error("no"); } })).rejects.toThrow("no");
    const left = new AbortController();
    await expect(downloadToThisDevice("z", { sign, save, prepare: async () => left.abort(), signal: left.signal })).rejects.toThrow();
    expect(save).toHaveBeenCalledTimes(1);
  });
});

it("asks for a file Safari's own apps can play", async () => {
  const saved: string[] = [];
  const deps = { sign: async () => ({ downloadUrl: "/v1/stream/a/download?sig=s" }), prepare: async () => {}, save: (url: string) => { saved.push(url); } };
  await downloadToThisDevice("a", { ...deps, safari: true });
  await downloadToThisDevice("a", deps);
  expect(saved).toEqual(["/v1/stream/a/download?sig=s&format=safari", "/v1/stream/a/download?sig=s"]);
});
