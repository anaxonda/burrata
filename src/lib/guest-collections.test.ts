import { describe, expect, it, vi } from "vitest";
import { GuestCollections, isGuestCollection } from "./guest-collections";
import { GuestPlaylists, MemoryBackend, parseGuestExport } from "./guest-playlists";
import { HttpTransport } from "./http-transport";
import { entryToRemove, occurrenceRows, removeEntryBatches } from "./playlist-rows";
import type { Track } from "./types";

const track = (id: string) => ({ id, title: `T${id}`, artist: "A" }) as unknown as Track;

describe("browser playlists as ordinary collections", () => {
  const make = () => new GuestCollections(new GuestPlaylists(new MemoryBackend()));

  it("creates, adds, opens, reorders, removes, renames and deletes through the normal commands", async () => {
    const c = make();
    const made = (await c.handle("create_collection", { name: "Mine" })).value as { id: string };
    expect(isGuestCollection(made.id)).toBe(true);
    await c.handle("append_playlist_entries", { collectionId: made.id, tracks: [track("1"), track("2"), track("3")] });
    const page = (await c.handle("list_tracks_page", { view: "collection", collectionId: made.id, offset: 0, limit: 10 })).value as { tracks: Track[]; total: number };
    expect(page.tracks.map(t => t.id)).toEqual(["1", "2", "3"]);
    await c.handle("move_playlist_entry", { collectionId: made.id, from: 0, to: 2 });
    await c.handle("remove_from_collection", { collectionId: made.id, trackIds: ["2"] });
    const after = (await c.handle("list_tracks_page", { view: "collection", collectionId: made.id })).value as { tracks: Track[] };
    expect(after.tracks.map(t => t.id)).toEqual(["3", "1"]);
    await c.handle("rename_collection", { collectionId: made.id, name: "Renamed" });
    expect((await c.list())[0]).toMatchObject({ name: "Renamed", trackCount: 2 });
    await c.handle("delete_collection", { collectionId: made.id });
    expect(await c.list()).toEqual([]);
  });

  it("exports with track details and imports them into a playlist that shows its tracks, repeats and order kept", async () => {
    const source = new GuestPlaylists(new MemoryBackend());
    const first = await source.create("Mix");
    await source.add(first.id, ["1", "2", "1"], [track("1"), track("2")]);
    const parsed = parseGuestExport((await source.exportJson(first.id))!);
    expect(parsed).toMatchObject({ name: "Mix", trackIds: ["1", "2", "1"], unresolved: 0 });
    const c = make();
    const made = (await c.handle("create_collection", { name: parsed.name })).value as { id: string };
    await c.handle("append_playlist_entries", { collectionId: made.id, trackIds: parsed.trackIds, tracks: parsed.tracks });
    const page = (await c.handle("list_tracks_page", { collectionId: made.id })).value as { tracks: Track[]; total: number };
    expect(page.tracks.map(t => t.id)).toEqual(["1", "2", "1"]);
  });

  it("reports tracks an older ids-only export cannot restore", () => {
    expect(parseGuestExport(JSON.stringify({ name: "Old", trackIds: ["1", "2"] }))).toMatchObject({ unresolved: 2, tracks: [] });
    expect(() => parseGuestExport("{}")).toThrow();
  });

  it("filters a browser playlist by the search text and removes exactly one repeated entry", async () => {
    const c = make();
    const made = (await c.handle("create_collection", { name: "Mine" })).value as { id: string };
    await c.handle("append_playlist_entries", { collectionId: made.id, trackIds: ["1", "2", "1"], tracks: [track("1"), { ...track("2"), artist: "Zoë" }] });
    const found = (await c.handle("list_tracks_page", { collectionId: made.id, query: "zoe" })).value as { tracks: Track[]; total: number };
    expect(found).toMatchObject({ total: 1 });
    await c.handle("remove_playlist_entries", { collectionId: made.id, positions: [2] });
    const after = (await c.handle("list_tracks_page", { collectionId: made.id })).value as { tracks: Track[] };
    expect(after.tracks.map(t => t.id)).toEqual(["1", "2"]);
  });

  it("restores all 501 guest songs after removal across two batches", async () => {
    const c = make();
    const { id } = (await c.handle("create_collection", { name: "Mine" })).value as { id: string };
    const songs = Array.from({ length: 501 }, (_, i) => track(String(i)));
    const list = async () => ((await c.handle("list_tracks_page", { collectionId: id })).value as { tracks: Track[] }).tracks;
    await c.handle("append_playlist_entries", { collectionId: id, tracks: songs });
    const result = await removeEntryBatches(id, occurrenceRows(await list(), true, true), async entries =>
      (await c.handle("remove_playlist_entries", { playlistId: id, entries })).value as { playlistId: string; removed: number[] });
    expect(await list()).toEqual([]);
    await c.handle("append_playlist_entries", { collectionId: id, tracks: result.removedTracks });
    expect((await list()).map(song => song.id)).toEqual(songs.map(song => song.id));
  });

  it("leaves host collections to the host", async () => {
    expect((await make().handle("rename_collection", { collectionId: "host-1", name: "x" })).handled).toBe(false);
  });

  it("lists host and browser playlists together for a guest, without a refused host call", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    http.setGuestPermissions({ library: { mode: "none" }, libraryAccess: { playlists: { mode: "none" } } } as never);
    const collections = make();
    http.setGuestCollections(collections);
    await collections.handle("create_collection", { name: "Mine" });
    const all = await http.call<{ name: string }[]>("list_collections");
    expect(all.map(c => c.name)).toEqual(["Mine"]);
    expect(fetchMock).not.toHaveBeenCalled();
  });
});

it("removes exactly the named copy of a repeated recording, as the normal playlist page asks", async () => {
  const c = new GuestCollections(new GuestPlaylists(new MemoryBackend()));
  const made = (await c.handle("create_collection", { name: "Repeats" })).value as { id: string };
  await c.handle("append_playlist_entries", { collectionId: made.id, trackIds: ["1", "2", "1"], tracks: [{ ...track("1"), playlistEntryId: "host-entry" }, track("2")] });
  const page = (await c.handle("list_tracks_page", { collectionId: made.id })).value as { tracks: Track[] };
  const entry = entryToRemove(occurrenceRows(page.tracks, true, true)[2]);
  expect(entry).toEqual({ trackId: "1", ordinal: 1 });
  const answer = (await c.handle("remove_playlist_entries", { playlistId: made.id, entries: [entry] })).value as { undoToken: string };
  expect(answer).toMatchObject({ playlistId: made.id, removed: [2] });
  const after = (await c.handle("list_tracks_page", { view: "collection", collectionId: made.id })).value as { tracks: Track[] };
  expect(after.tracks.map(item => item.id)).toEqual(["1", "2"]);
  // Undo puts the copy back where it was.
  await c.handle("append_playlist_entries", { collectionId: made.id, undoTokens: [answer.undoToken] });
  const back = (await c.handle("list_tracks_page", { collectionId: made.id })).value as { tracks: Track[] };
  expect(back.tracks.map(item => item.id)).toEqual(["1", "2", "1"]);
});
