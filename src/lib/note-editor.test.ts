import { describe, expect, it } from "vitest";
import { noteTargetArgs, noteTargetTitle, trackEditorContext } from "./note-editor";
import type { Track } from "./types";

const track = { id: "youtube:a", title: "Marea", artist: "Fred again..", album: "Actual Life 3" } as Track;

describe("note editor targets", () => {
  it("addresses a playlist entry by playlist and row position, other levels by track", () => {
    const request = { track, playlistId: "p1", position: 4 };
    expect(noteTargetArgs(request, "playlist_entry")).toEqual({ kind: "playlist_entry", trackId: "youtube:a", playlistId: "p1", position: 4 });
    expect(noteTargetArgs(request, "track")).toEqual({ kind: "track", trackId: "youtube:a" });
    expect(noteTargetArgs(request, "album")).toEqual({ kind: "album", trackId: "youtube:a" });
  });
  it("uses a fixed target as is", () => {
    const request = { target: { kind: "playlist" as const, label: "Mix", args: { playlistId: "p1" } } };
    expect(noteTargetArgs(request, "track")).toEqual({ playlistId: "p1", kind: "playlist" });
    expect(noteTargetTitle(request)).toBe("Mix");
  });
  it("is in a playlist only with a playlist id and a row position", () => {
    expect(trackEditorContext({ track, playlistId: "p1", position: 0 }).inPlaylist).toBe(true);
    expect(trackEditorContext({ track, playlistId: "p1", position: null }).inPlaylist).toBe(false);
    expect(trackEditorContext({ track, playlistId: null, position: 2 }).inPlaylist).toBe(false);
    expect(trackEditorContext({ track: { ...track, album: " " } as Track }).hasAlbum).toBe(false);
  });
});
