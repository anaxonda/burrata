import { describe, expect, it, vi } from "vitest";
import { HttpTransport } from "./http-transport";
import { GUEST_NEVER, refusedLocally } from "./guest-gate";
import { cleanErrorText, isSilentRefusal, NOT_SHARED_ACTION, NOT_SHARED_BACKGROUND } from "./not-shared";
import type { GuestSwitches } from "./my-permissions";

// The iPad guest from the live report: only Jellyfin shared, host playback off.
const jellyfinOnly: GuestSwitches = {
  library: { mode: "none" },
  libraryAccess: { jellyfin: true, savedLibrary: false, subsonic: false, playlists: { mode: "none" } },
  searchOnline: true, playback: "none", browserPlaylists: true, savePlaylistsOnServer: false, exportPlaylists: false,
  editPlaylists: { mode: "none" }, saveToDevice: true, downloadOnServer: false, canStartParty: true, spotify: "off", youtube: "off",
};

describe("guest library gate", () => {
  it("refuses saved-library, playlist and collection reads the host did not share", () => {
    expect(refusedLocally("list_playlists", {}, jellyfinOnly)).toBe(true);
    expect(refusedLocally("list_collections", {}, jellyfinOnly)).toBe(true);
    expect(refusedLocally("list_tracks_page", { view: "library" }, jellyfinOnly)).toBe(true);
    expect(refusedLocally("ui_list_tracks_page", { view: "collection", collectionId: "c1" }, jellyfinOnly)).toBe(true);
    expect(refusedLocally("browse_jellyfin", {}, jellyfinOnly)).toBe(false);
  });
  it("allows what is shared", () => {
    const shared = { ...jellyfinOnly, libraryAccess: { ...jellyfinOnly.libraryAccess, savedLibrary: true, playlists: { mode: "selected" as const, playlists: ["c1"] } } };
    expect(refusedLocally("list_tracks_page", { view: "library" }, shared)).toBe(false);
    expect(refusedLocally("list_tracks_page", { view: "collection", collectionId: "c1" }, shared)).toBe(false);
    expect(refusedLocally("list_tracks_page", { view: "collection", collectionId: "c2" }, shared)).toBe(true);
    expect(refusedLocally("list_playlists", {}, shared)).toBe(false);
  });
  it("sends nothing and shows no toast text for refused boot reads", async () => {
    const fetchMock = vi.fn();
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    http.setGuestPermissions(jellyfinOnly);
    for (const [tool, args] of [["list_playlists", {}], ["list_tracks_page", { view: "library", limit: 1, offset: 0 }]] as const) {
      const failure = (await http.callTool(tool, args as Record<string, unknown>).catch(error => error)) as Error;
      expect(isSilentRefusal(String(failure))).toBe(true);
      expect(failure.message).toBe(NOT_SHARED_BACKGROUND);
    }
    expect(fetchMock).not.toHaveBeenCalled();
  });
  it("turns a server refusal into friendly text for a guest, never the raw message", async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response(JSON.stringify({ isError: true, structuredContent: { error: { code: "TOKEN_SCOPE_DENIED", message: "The host has not shared that library view with guests" } } }), { status: 403 }));
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    const action = (await http.callTool("save_library_tracks", {}).catch(error => error)) as Error;
    expect(action.message).toBe(NOT_SHARED_ACTION);
  });
  it("strips class prefixes from any shown error", () => {
    expect(cleanErrorText("WebCallError: Nope")).toBe("Nope");
    expect(cleanErrorText("Error: WebCallError: Nope")).toBe("Nope");
    expect(cleanErrorText("Could not play")).toBe("Could not play");
  });
});

it("only answers for the server with calls it refuses every guest", () => {
  const rust = Object.values(import.meta.glob("../../crates/burrata-daemon/src/{remote,guest_access,party}.rs", { query: "?raw", import: "default", eager: true }) as Record<string, string>).join("\n");
  const list = (name: string) => [...(new RegExp(`const ${name}: &\\[[^\\]]*\\] = &\\[([\\s\\S]*?)\\];`).exec(rust)?.[1] ?? "")
    .replace(/\/\/.*$/gm, "").matchAll(/"([a-z0-9_]+)"/g)].map((match) => match[1]);
  // Lists that can let a permissioned guest through; GUEST_DENIED_READ and INTENTIONALLY_DENIED cannot.
  const granting = ["BASELINE", "SEARCH_TOOLS", "OPEN_TOOLS", "PLAYABLE_READ_TOOLS", "SELECTED_LIBRARY_TOOLS",
    "CATALOG_PAGE_TOOLS", "CATALOG_MORE_TOOLS", "PLAYLIST_EDIT_TOOLS", "EXPORT_TOOLS", "SERVER_DOWNLOAD_TOOLS",
    "PLAYBACK_READ_TOOLS", "ACCOUNT_PLAYLIST_TOOLS"].flatMap(list);
  const refused = new Set([...list("GUEST_DENIED_READ"), ...list("INTENTIONALLY_DENIED")]);
  expect(refused.size).toBeGreaterThan(50);
  const offenders = [...GUEST_NEVER].filter((tool) => granting.includes(tool) || (!refused.has(tool) && list("GUEST_ALLOWED").includes(tool)));
  expect(offenders).toEqual([]);
});
