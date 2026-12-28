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
  it("continues the records for every new guest session on the same host, and no other", () => {
    const storage = memory();
    let t = 1;
    // Each visit is a new guest session: after the last one expired, or was revoked.
    const visit = (host: string) => new GuestStore(storage, host, () => t++);
    const first = visit("aaaa1111");
    first.recordPlay(song("a"));
    first.setLiked(song("a"), true);
    const again = visit("aaaa1111");
    expect(again.history().map((play) => play.trackId)).toEqual(["a"]);
    expect(again.likes().map((like) => like.trackId)).toEqual(["a"]);
    // Another host at the same address.
    const other = visit("bbbb2222");
    expect([other.history(), other.likes(), other.isLiked("a")]).toEqual([[], [], false]);
    other.recordPlay(song("b"));
    other.clearHistory();
    other.setLiked(song("a"), false);
    expect(visit("aaaa1111").history()).toHaveLength(1);
    expect(visit("aaaa1111").likes()).toHaveLength(1);
    // One id is never a prefix of another.
    expect(visit("aaaa").history()).toEqual([]);
    expect(visit("aaaa1111.play").history()).toEqual([]);
  });

  const oldRecord = () => JSON.stringify({ version: 1, queue: [], history: [{ trackId: "local:old", playedAt: 1 }, { trackId: "local:old", playedAt: 2 }], likes: ["local:liked", "local:old"], notes: [] });

  it("moves the shared record of older versions here without losing a play or a like", () => {
    const storage = memory();
    storage.setItem("burrata.guest.v1", oldRecord());
    let store = new GuestStore(storage, "h", () => 50);
    expect(store.history().map((play) => [play.trackId, play.playedAt, play.track])).toEqual([["local:old", 2, undefined], ["local:old", 1, undefined]]);
    expect(store.likes().map((like) => like.trackId)).toEqual(["local:liked", "local:old"]);
    expect(storage.getItem("burrata.guest.v1")).toBeNull();
    // The host's listing fills in what only had an id, and it is kept.
    store.fill(song("local:old", { provider: "local" }));
    store = new GuestStore(storage, "h");
    expect(store.history().map((play) => play.track?.title)).toEqual(["Song local:old", "Song local:old"]);
    expect(store.likes().map((like) => like.track?.title)).toEqual([undefined, "Song local:old"]);
    store.clearHistory();
    expect(new GuestStore(storage, "h").history()).toEqual([]);
  });

  it("moves the records kept per guest session, never released", () => {
    const storage = memory();
    const play = { trackId: "a", playedAt: 5, sessionId: "guest-000000000000005-x", track: song("a") };
    storage.setItem("burrata.guest.v2.guest-one.play.guest-000000000000005-x", JSON.stringify(play));
    storage.setItem("burrata.guest.v2.guest-one.like.youtube:a", JSON.stringify({ trackId: "youtube:a", likedAt: 5, track: song("youtube:a") }));
    const store = new GuestStore(storage, "h");
    expect(store.history()).toEqual([play]);
    expect(store.isLiked("youtube:a")).toBe(true);
    expect([...storage.map.keys()].every((key) => key.startsWith("burrata.guest.v3.h."))).toBe(true);
  });

  it("keeps the old record while the storage cannot take it, and clearing still removes it", () => {
    const storage = memory();
    storage.setItem("burrata.guest.v1", oldRecord());
    const set = storage.setItem;
    storage.setItem = (key, value) => { if (key !== "burrata.guest.v1") throw new DOMException("full", "QuotaExceededError"); set(key, value); };
    let store = new GuestStore(storage, "h");
    const left = JSON.parse(storage.getItem("burrata.guest.v1")!) as { history: unknown[]; likes: unknown[] };
    expect([left.history.length, left.likes.length]).toEqual([2, 2]);
    store.clearHistory();
    store.setLiked(song("local:liked"), false);
    store.setLiked(song("local:old"), false);
    expect(storage.getItem("burrata.guest.v1")).toBeNull();
    storage.setItem = set;
    store = new GuestStore(storage, "h");
    expect([store.history(), store.likes()]).toEqual([[], []]);
  });

  it("counts 500 moved plays of any old id before a new one, and drops the oldest", () => {
    const storage = memory();
    const history = Array.from({ length: HISTORY_LIMIT }, (_, i) => ({ trackId: "a", playedAt: i + 1, sessionId: `guest-${(HISTORY_LIMIT - i).toString(16).padStart(8, "f")}-uuid`, track: song("a") }));
    storage.setItem("burrata.guest.v1", JSON.stringify({ version: 1, history, likes: [] }));
    const store = new GuestStore(storage, "h", () => 10_000);
    store.recordPlay(song("new"));
    const kept = store.history();
    expect(kept).toHaveLength(HISTORY_LIMIT);
    expect([kept[0]!.trackId, kept[1]!.playedAt, kept.slice(-1)[0]!.playedAt]).toEqual(["new", HISTORY_LIMIT, 2]);
    store.removePlay(kept[1]!.sessionId);
    expect(store.history()).toHaveLength(HISTORY_LIMIT - 1);
  });

  it("skips what it cannot read and keeps going", () => {
    const storage = memory();
    storage.setItem("burrata.guest.v1", JSON.stringify({ version: 1, history: [null, { trackId: "a", playedAt: 1e20 }, { trackId: "b", playedAt: 2 }], likes: [null, 5, "b"] }));
    storage.setItem("burrata.guest.v3.h.play.guest-000000000000009-x", "{not json");
    storage.setItem("burrata.guest.v3.h.like.bad", JSON.stringify({ trackId: "bad", likedAt: 9, track: { title: 1 } }));
    const store = new GuestStore(storage, "h");
    expect(store.history().map((play) => play.trackId)).toEqual(["b"]);
    expect(store.likes().map((like) => [like.trackId, like.track])).toEqual([["b", undefined], ["bad", undefined]]);
    // Ids the host would refuse, and with them the whole question.
    for (const [n, trackId] of ["", "x".repeat(2001), "é".repeat(1001)].entries()) storage.setItem(`burrata.guest.v3.h.like.${n}`, JSON.stringify({ trackId, likedAt: n }));
    expect(store.likes().map((like) => like.trackId)).toEqual(["b", "bad"]);
  });

  it("removes a guest session's leftovers when clearing or unliking", () => {
    const storage = memory();
    const set = storage.setItem;
    storage.setItem("burrata.guest.v2.one.play.p", JSON.stringify({ trackId: "a", playedAt: 5, sessionId: "p" }));
    storage.setItem("burrata.guest.v2.one.like.a", JSON.stringify({ trackId: "a", likedAt: 5 }));
    // Nothing new fits: the move has to wait.
    storage.setItem = () => { throw new DOMException("full", "QuotaExceededError"); };
    const store = new GuestStore(storage, "h");
    expect(storage.map.size).toBe(2);
    store.clearHistory();
    store.setLiked(song("a"), false);
    expect(storage.map.size).toBe(0);
    storage.setItem = set;
  });

  it("moves nothing without the host's id", () => {
    const storage = memory();
    storage.setItem("burrata.guest.v1", oldRecord());
    new GuestStore(storage, "");
    expect([...storage.map.entries()]).toEqual([["burrata.guest.v1", oldRecord()]]);
  });

  it("loses nothing when two tabs write in turn", () => {
    const storage = memory();
    const one = new GuestStore(storage, "h"), two = new GuestStore(storage, "h");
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
    storage.setItem("burrata.guest.v3.other.like.x", "x".repeat(size));
    const store = new GuestStore(storage, "g", () => t++, (message) => told.push(message));
    for (const id of ["p1", "p2", "p3"]) store.recordPlay(song(id));
    expect(told).toEqual([]);
    store.recordPlay(song("p4"));
    store.recordPlay(song("p5"));
    expect(store.history().map((play) => play.trackId)).toEqual(["p5", "p4", "p3"]);
    expect(store.setLiked(song("p5"), true)).toBe(true);
    expect(store.history().map((play) => play.trackId)).toEqual(["p5", "p4"]);
    expect(told).toEqual(["This browser's storage is full, so your oldest listening history is being removed."]);
    // Another host's records are never given up.
    expect(storage.map.has("burrata.guest.v3.other.like.x")).toBe(true);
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
