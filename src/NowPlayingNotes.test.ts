// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount, tick } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const callMock = vi.fn();
vi.mock("./lib/api", () => ({ call: (...args: unknown[]) => callMock(...args) }));
import NowPlayingNotes from "./NowPlayingNotes.svelte";
import { noteTargetArgs, trackEditorContext } from "./lib/note-editor";
import type { Track } from "./lib/types";

let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) await unmount(instance); instance = undefined; document.body.innerHTML = ""; callMock.mockReset(); });
const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(resolve => setTimeout(resolve, 0)); await tick(); } };
const track = { id: "youtube:aaaaaaaaaaa", provider: "youtube", providerId: "aaaaaaaaaaa", sourceUrl: "", title: "Marea", artist: "Fred again..", favorite: false, provenance: {} } as Track;

it("looks up the entry note through the playing occurrence, not the viewed playlist position", async () => {
  callMock.mockResolvedValue({ notes: [] });
  instance = mount(NowPlayingNotes, { target: document.body, props: { track, playlistId: "playlist-1", position: 7, occurrenceId: "occ-9" } });
  await settle();
  expect(callMock).toHaveBeenCalledWith("notes_get", { args: { trackId: track.id, playlistId: "playlist-1", occurrenceId: "occ-9" } });
});

it("falls back to the viewed playlist position when no source occurrence is known", async () => {
  callMock.mockResolvedValue({ notes: [] });
  instance = mount(NowPlayingNotes, { target: document.body, props: { track, playlistId: "playlist-1", position: 3 } });
  await settle();
  expect(callMock).toHaveBeenCalledWith("notes_get", { args: { trackId: track.id, playlistId: "playlist-1", position: 3 } });
});

it("addresses the entry note by occurrence in the editor", () => {
  const request = { track, playlistId: "playlist-1", position: null, occurrenceId: "occ-9" };
  expect(noteTargetArgs(request, "playlist_entry")).toEqual({ kind: "playlist_entry", trackId: track.id, playlistId: "playlist-1", occurrenceId: "occ-9" });
  expect(trackEditorContext(request).inPlaylist).toBe(true);
  expect(trackEditorContext({ track, playlistId: "playlist-1", position: null }).inPlaylist).toBe(false);
});
