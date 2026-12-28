import { describe, expect, it, vi } from "vitest";
import { GuestStore, HISTORY_LIMIT, downloadToThisDevice, storedTrack } from "./guest-store";
import type { Track } from "./types";

const memory = () => {
  const map = new Map<string, string>();
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => void map.set(key, value),
    removeItem: (key: string) => void map.delete(key),
    map,
  };
};

const song = (id: string, extra: Partial<Track> = {}): Track => ({
  id, provider: "youtube", providerId: id, sourceUrl: `https://www.youtube.com/watch?v=${id}`,
  artist: "Artist", title: `Song ${id}`, favorite: false, provenance: {}, ...extra,
});

describe("GuestStore", () => {
  it("keeps queue, history, likes and notes in browser storage only", () => {
    const storage = memory();
    let t = 1;
    const store = new GuestStore(storage, () => t++);
    store.enqueue("a");
    store.enqueue("b");
    store.dequeue(0);
    store.recordPlay(song("a"));
    store.setLiked(song("a"), true);
    store.setLiked(song("a"), true);
    store.setNote("track:a", "great");
    const data = store.read();
    expect(data.queue.map((item) => item.trackId)).toEqual(["b"]);
    expect(data.history[0].trackId).toBe("a");
    expect(data.likes.map((like) => like.trackId)).toEqual(["a"]);
    expect(store.isLiked("a")).toBe(true);
    expect(data.notes[0]).toMatchObject({ targetKey: "track:a", body: "great" });
    expect([...storage.map.keys()]).toEqual(["burrata.guest.v1"]);
    store.setNote("track:a", " ");
    store.setLiked(song("a"), false);
    expect(store.read().notes).toEqual([]);
    expect(JSON.parse(store.exportJson()).likes).toEqual([]);
  });

  it("bounds history and survives corrupt storage", () => {
    const storage = memory();
    const store = new GuestStore(storage);
    for (let i = 0; i < HISTORY_LIMIT + 5; i++) store.recordPlay(song(`t${i}`));
    expect(store.read().history).toHaveLength(HISTORY_LIMIT);
    storage.setItem("burrata.guest.v1", "{not json");
    expect(store.read().queue).toEqual([]);
    store.clear();
    expect(storage.map.size).toBe(0);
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
