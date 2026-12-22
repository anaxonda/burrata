import { describe, expect, it, vi } from "vitest";
import { GuestPlaylists, HostRefusedTracks, MemoryBackend, indexedDbBackend } from "./guest-playlists";
import { allowedFrom, loadMyPermissions, type MyPermissions } from "./my-permissions";

const make = () => {
  let n = 0;
  let t = 0;
  return new GuestPlaylists(new MemoryBackend(), () => ++t, () => `id${++n}`);
};

describe("GuestPlaylists", () => {
  it("creates, adds, removes, renames and deletes in the browser", async () => {
    const store = make();
    const p = await store.create("  Road trip ");
    expect(p.name).toBe("Road trip");
    await store.add(p.id, ["a", "b", "c"]);
    await store.removeAt(p.id, 1);
    await store.rename(p.id, "Drive");
    expect((await store.get(p.id))?.trackIds).toEqual(["a", "c"]);
    expect((await store.list())[0].name).toBe("Drive");
    await store.delete(p.id);
    expect(await store.list()).toEqual([]);
  });

  it("creates distinct persistent playlists without secure-context randomUUID", async () => {
    vi.stubGlobal("crypto", { getRandomValues: crypto.getRandomValues.bind(crypto) });
    try {
      const backend = new MemoryBackend();
      const store = new GuestPlaylists(backend);
      await store.create("Road trip");
      await store.create("At home");
      const reopened = await new GuestPlaylists(backend).list();
      expect(reopened.map(({ name }) => name).sort()).toEqual(["At home", "Road trip"]);
      expect(new Set(reopened.map(({ id }) => id)).size).toBe(2);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("exports as JSON", async () => {
    const store = make();
    const p = await store.create("X");
    await store.add(p.id, ["a"]);
    expect(JSON.parse((await store.exportJson(p.id))!)).toMatchObject({ name: "X", trackIds: ["a"], version: 2 });
    expect(await store.exportJson("nope")).toBeNull();
  });

  it("saves to the server through create_playlist then add_tracks_to_playlist", async () => {
    const store = make();
    const p = await store.create("Mix");
    await store.add(p.id, ["a", "b"]);
    const call = vi.fn(async (tool: string) => (tool === "create_playlist" ? { playlistId: "srv1" } : {}));
    expect(await store.saveToServer(p.id, call)).toBe("srv1");
    expect(call).toHaveBeenNthCalledWith(1, "create_playlist", { name: "Mix" });
    expect(call).toHaveBeenNthCalledWith(2, "add_tracks_to_playlist", { playlistId: "srv1", trackIds: ["a", "b"] });
  });

  it("sends nothing for an empty playlist", async () => {
    const store = make();
    const empty = await store.create("Empty");
    const call = vi.fn();
    expect(await store.saveToServer(empty.id, call)).toBeNull();
    expect(call).not.toHaveBeenCalled();
  });
});

describe("my permissions", () => {
  const guest = (permissions: Partial<MyPermissions["permissions"] & object>): MyPermissions => ({
    kind: "guest",
    permissions: {
      library: { mode: "none" },
      searchOnline: false,
      playback: "none",
      browserPlaylists: false,
      savePlaylistsOnServer: false,
      exportPlaylists: false,
      editPlaylists: { mode: "none" },
      saveToDevice: false,
      downloadOnServer: false,
      ...permissions,
    },
  });

  it("a new guest may do nothing; owners are unrestricted", () => {
    const a = allowedFrom(guest({}));
    expect(a).toMatchObject({ library: "none", search: false, queue: false, fullControl: false, saveToDevice: false });
    expect(allowedFrom({ kind: "owner", permissions: null }).fullControl).toBe(true);
    expect(allowedFrom(null).library).toBe("all");
  });

  it("maps playback levels and switches", () => {
    expect(allowedFrom(guest({ playback: "queue" }))).toMatchObject({ queue: true, fullControl: false });
    expect(allowedFrom(guest({ playback: "full", browserPlaylists: true }))).toMatchObject({ queue: true, fullControl: true, browserPlaylists: true });
  });

  it("loadMyPermissions tolerates a server without the tool", async () => {
    expect(await loadMyPermissions(async () => { throw new Error("x"); })).toBeNull();
  });
});

describe("indexedDbBackend", () => {
  it("stores reactive (proxied) track snapshots as plain data", async () => {
    const stored: unknown[] = [];
    // Enough of IDBFactory for one put; like the real store it structured-clones what it is given.
    const request = <T,>(result: () => T) => {
      const made = { result: undefined as T, error: null as unknown, onsuccess: null as null | (() => void), onerror: null as null | (() => void) };
      queueMicrotask(() => { try { made.result = result(); made.onsuccess?.(); } catch (error) { made.error = error; made.onerror?.(); } });
      return made;
    };
    const db = { close() {}, transaction: () => ({ objectStore: () => ({ put: (value: unknown) => request(() => { stored.push(structuredClone(value)); }) }) }) };
    const factory = { open: () => request(() => db) } as unknown as IDBFactory;
    const track = new Proxy({ id: "a", title: "Song", artist: "Band" }, {});
    await indexedDbBackend(factory).put({ id: "p", name: "Mine", trackIds: ["a"], tracks: new Proxy([track], {}) as never, updatedAt: 1 });
    expect(stored).toEqual([{ id: "p", name: "Mine", trackIds: ["a"], tracks: [{ id: "a", title: "Song", artist: "Band" }], updatedAt: 1 }]);
  });
});

it("sends every track in one batch and says so when the host takes none", async () => {
  const store = make();
  const mine = await store.create("Road trip");
  await store.add(mine.id, ["a"]);
  const calls: [string, object][] = [];
  const call = async (tool: string, args: object) => {
    calls.push([tool, args]);
    if (tool === "create_playlist") return { playlistId: "h1" };
    throw new Error("refused");
  };
  await expect(store.saveToServer(mine.id, call)).rejects.toThrow(HostRefusedTracks);
  await expect(store.saveToServer(mine.id, call)).rejects.toThrow("Road trip was not saved, and nothing was left on the host.");
  await expect(store.saveToServer(mine.id, call)).rejects.not.toThrow("500");
  await store.add(mine.id, Array.from({ length: 500 }, () => "a"));
  await expect(store.saveToServer(mine.id, call)).rejects.toThrow("at most 500 tracks");
  expect(calls.slice(0, 2)).toEqual([["create_playlist", { name: "Road trip" }], ["add_tracks_to_playlist", { playlistId: "h1", trackIds: ["a"] }]]);
});

it("names the host's playlist limit, which the host reports with the tracks", async () => {
  const store = new GuestPlaylists(new MemoryBackend());
  const mine = await store.create("One more");
  await store.add(mine.id, ["a"]);
  const call = async (tool: string) => {
    if (tool === "create_playlist") return { playlistId: "h1" };
    throw Object.assign(new Error("limit"), { code: "GUEST_PLAYLIST_LIMIT" });
  };
  await expect(store.saveToServer(mine.id, call)).rejects.toThrow("already saved 20 playlists there");
});
