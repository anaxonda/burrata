import { describe, expect, it } from "vitest";
import { pageCapabilities } from "./page-capabilities";
import type { MyPermissions } from "./my-permissions";

const guest = (permissions: object) => ({ kind: "guest", permissions }) as unknown as MyPermissions;

describe("pageCapabilities", () => {
  it("leaves the host and paired devices everything", () => {
    const page = pageCapabilities(false, null);
    expect(page.hostTools).toBe(true);
    expect(page.views).toBeNull();
    expect(page.trackSorts).toBeNull();
  });
  it("grants a guest nothing before its permissions load or when nothing is shared", () => {
    for (const me of [null, guest({ libraryAccess: {} })]) {
      const page = pageCapabilities(true, me);
      expect(page.views).toEqual([]);
      expect(page.library).toBe(false);
      expect(page.exportPlaylists || page.saveToHost || page.editsPlaylist("p")).toBe(false);
    }
  });
  it("offers only the granted views and public sorts", () => {
    const saved = pageCapabilities(true, guest({ libraryAccess: { jellyfin: true } }));
    expect(saved.views).toEqual(["tracks", "artists", "albums"]);
    expect(saved.trackSorts).not.toContain("dateAdded");
    expect(saved.entitySorts).not.toContain("lastPlayed");
    const lists = pageCapabilities(true, guest({ libraryAccess: { playlists: { mode: "selected", playlists: ["a"] } }, editPlaylists: { mode: "selected", playlists: ["a"] } }));
    expect(lists.views).toEqual(["playlists"]);
    expect(lists.editsPlaylist("a")).toBe(true);
    expect(lists.editsPlaylist("b")).toBe(false);
  });
});
