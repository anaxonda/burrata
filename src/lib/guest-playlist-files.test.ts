import { describe, expect, it, vi } from "vitest";
import { importGuestPlaylist, saveGuestPlaylistToHost } from "./guest-playlist-files";
import type { GuestPlaylists } from "./guest-playlists";

const track = { id: "a", provider: "jellyfin", providerId: "a", title: "Song", artist: "Artist", sourceUrl: "", favorite: false, provenance: {} };
const file = (value: unknown) => ({ name: "Mix.json", text: async () => (typeof value === "string" ? value : JSON.stringify(value)) }) as File;

describe("guest playlist files", () => {
  it("imports into a browser playlist, keeping order and repeats", async () => {
    const call = vi.fn(async () => ({ id: "guest:new" }));
    const message = await importGuestPlaylist(call as never, file({ name: "Mix", trackIds: ["a", "gone", "a"], tracks: [track] }));
    expect(call).toHaveBeenNthCalledWith(1, "create_collection", { name: "Mix" });
    expect(call).toHaveBeenNthCalledWith(2, "append_playlist_entries", { collectionId: "guest:new", trackIds: ["a", "a"], tracks: [track] });
    expect(message).toContain("1 could not be restored");
  });
  it("refuses a file that is not a playlist without making anything", async () => {
    const call = vi.fn();
    expect(await importGuestPlaylist(call as never, file("nope"))).toBe("That file is not a Burrata playlist.");
    expect(call).not.toHaveBeenCalled();
  });
  it("says whether the host took a copy", async () => {
    const store = (made: string | null) => ({ saveToServer: vi.fn(async () => made) }) as unknown as GuestPlaylists;
    expect(await saveGuestPlaylistToHost(store("p"), vi.fn(), "guest:x", "Mine")).toEqual({ saved: true, message: "Saved Mine on the host." });
    expect((await saveGuestPlaylistToHost(store(null), vi.fn(), "guest:x", "Mine")).saved).toBe(false);
    const refusing = { saveToServer: vi.fn(async () => { throw new Error("no"); }) } as unknown as GuestPlaylists;
    expect((await saveGuestPlaylistToHost(refusing, vi.fn(), "guest:x", "Mine")).message).toBe("The host did not allow saving this playlist.");
  });
});
