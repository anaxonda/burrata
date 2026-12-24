import { describe, expect, it, vi } from "vitest";
import { GuestStore, HISTORY_LIMIT, downloadToThisDevice } from "./guest-store";

const memory = () => {
  const map = new Map<string, string>();
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => void map.set(key, value),
    removeItem: (key: string) => void map.delete(key),
    map,
  };
};

describe("GuestStore", () => {
  it("keeps queue, history, likes and notes in browser storage only", () => {
    const storage = memory();
    let t = 1;
    const store = new GuestStore(storage, () => t++);
    store.enqueue("a");
    store.enqueue("b");
    store.dequeue(0);
    store.recordPlay("a");
    store.setLiked("a", true);
    store.setLiked("a", true);
    store.setNote("track:a", "great");
    const data = store.read();
    expect(data.queue.map((item) => item.trackId)).toEqual(["b"]);
    expect(data.history[0].trackId).toBe("a");
    expect(data.likes).toEqual(["a"]);
    expect(store.isLiked("a")).toBe(true);
    expect(data.notes[0]).toMatchObject({ targetKey: "track:a", body: "great" });
    expect([...storage.map.keys()]).toEqual(["burrata.guest.v1"]);
    store.setNote("track:a", " ");
    store.setLiked("a", false);
    expect(store.read().notes).toEqual([]);
    expect(JSON.parse(store.exportJson()).likes).toEqual([]);
  });

  it("bounds history and survives corrupt storage", () => {
    const storage = memory();
    const store = new GuestStore(storage);
    for (let i = 0; i < HISTORY_LIMIT + 5; i++) store.recordPlay(`t${i}`);
    expect(store.read().history).toHaveLength(HISTORY_LIMIT);
    storage.setItem("burrata.guest.v1", "{not json");
    expect(store.read().queue).toEqual([]);
    store.clear();
    expect(storage.map.size).toBe(0);
  });

  it("downloads through a signed download URL the browser saves", async () => {
    const save = vi.fn();
    const sign = vi.fn(async (id: string) => ({ downloadUrl: `/v1/stream/${id}/download?dev=d&exp=1&sig=s` }));
    await downloadToThisDevice("local:x", { sign, save });
    expect(sign).toHaveBeenCalledWith("local:x");
    expect(save).toHaveBeenCalledWith("/v1/stream/local:x/download?dev=d&exp=1&sig=s");
    await expect(downloadToThisDevice("y", { sign: async () => { throw new Error("no"); }, save })).rejects.toThrow("no");
    expect(save).toHaveBeenCalledTimes(1);
  });
});

it("asks for a file Safari's own apps can play", async () => {
  const saved: string[] = [];
  const sign = async () => ({ downloadUrl: "/v1/stream/a/download?sig=s" });
  await downloadToThisDevice("a", { sign, save: (url) => saved.push(url), safari: true });
  await downloadToThisDevice("a", { sign, save: (url) => saved.push(url) });
  expect(saved).toEqual(["/v1/stream/a/download?sig=s&format=safari", "/v1/stream/a/download?sig=s"]);
});
