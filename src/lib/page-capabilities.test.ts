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
  it("keeps browser controls independent of permission to control the host", () => {
    expect(pageCapabilities(true, guest({ playback: "none", searchOnline: true }))).toMatchObject({
      profile: "listening", pause: true, add: true, playNext: true, manageParty: false, hostTools: false,
    });
    expect(pageCapabilities(true, null)).toMatchObject({ pause: false, add: false, skip: "off" });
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
  it("offers Radio for online search or shared stations and puts favorites in Playlists", () => {
    expect(pageCapabilities(true, guest({radioStations:{mode:"all"}})).views).toEqual(["playlists", "radio"]);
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
  });
  it("keeps old party controls and denies unknown versions without borrowing listening grants", () => {
    const me = guest({ searchOnline: true, libraryAccess: { savedLibrary: true } });
    const settings = { beats: true, pauseControl: "everyone", allowPlayNext: true } as const;
    const legacy = { active: true, settings, skip: { mode: "direct" } } as import("./party").PartyGuestState;
    expect(pageCapabilities("party", me, legacy)).toMatchObject({ beats: true, pause: true, skip: "direct", library: false, lyrics: false, removeOwn: false });
    const capabilities = { version: 1, sources: ["deezer", "spotify"], savedLibrary: false, playlists: 1, catalogPages: true, lyrics: true, beats: false, pause: false, skip: "vote" as const, add: false, playNext: true, removeOwn: true, manageParty: true, speaker: false };
    const read = () => pageCapabilities("party", me, { ...legacy, capabilities });
    expect(read()).toMatchObject({ profile: "delegated", hostTools: false, library: false, hostPlaylists: true, add: false, lyrics: true, wordLookup: false, pause: false, sources: ["deezer"] });
    capabilities.manageParty = false;
    capabilities.speaker = true;
    expect(read()).toMatchObject({ profile: "party", speaker: true, manageParty: false });
    capabilities.version++;
    expect(read()).toMatchObject({ hostTools: false, sources: [], pause: false, skip: "off", library: false, lyrics: false, removeOwn: false });
  });
});
