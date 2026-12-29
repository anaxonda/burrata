import { describe, expect, it } from "vitest";
import { pageCapabilities, partyCapabilities } from "./page-capabilities";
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
    expect(saved.views).toEqual(["tracks", "artists", "albums", "playlists", "history"]);
    expect(saved.trackSorts).not.toContain("dateAdded");
    expect(saved.entitySorts).not.toContain("lastPlayed");
    const lists = pageCapabilities(true, guest({ libraryAccess: { playlists: { mode: "selected", playlists: ["a"] } }, editPlaylists: { mode: "selected", playlists: ["a"] } }));
    expect(lists.views).toEqual(["playlists", "history"]);
    expect(lists.editsPlaylist("a")).toBe(true);
    expect(lists.editsPlaylist("b")).toBe(false);
  });
  it("offers Radio only while the host allows online search", () => {
    expect(pageCapabilities(true, guest({radioStations:{mode:"all"}})).views).toContain("radio");
    expect(pageCapabilities(true, guest({ searchOnline: true })).views).toEqual(["playlists", "history", "radio"]);
    // With nothing to listen to there is no history or likes entry either; the owner always has both.
    expect(pageCapabilities(true, guest({})).views).toEqual([]);
    expect(pageCapabilities(true, null).personal).toBe(false);
    expect(pageCapabilities(false, null).personal).toBe(true);
    expect(pageCapabilities(true, guest({ searchOnline: false, libraryAccess: { savedLibrary: true } })).views).not.toContain("radio");
  });
  it("gives beats to a guest only with the host's switch, and follows the party setting", () => {
    expect(pageCapabilities(false, null).beats).toBe(true);
    expect(pageCapabilities(true, null).beats).toBe(false);
    expect(pageCapabilities(true, guest({ searchOnline: true })).beats).toBe(false);
    expect(pageCapabilities(true, guest({ beats: true })).beats).toBe(true);
    expect(partyCapabilities({ beats: true }, "direct").beats).toBe(true);
    expect(partyCapabilities({ shareLibrary: true }, "direct").beats).toBe(false);
  });
});
