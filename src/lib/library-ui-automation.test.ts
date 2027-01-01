import { describe, expect, it } from "vitest";
import commands from "../../crates/burrata-service/data/commands.json";
import { buildClassicalIndex, classicalEntries } from "./classical-library";
import { initialLibraryBrowserState } from "./library";
import { classicalLibraryState, classicalPageReceipt, resolveClassicalTarget } from "./library-ui-automation";
import { browserSettings, findSettings, settingForTarget, settingsControlId, settingsSearchTargets } from "./settings-search";
import { pageCapabilities } from "./page-capabilities";
import type { Track } from "./types";

function tagged(composer: string, work: string, part: number, album: string): Track {
  const path = `/music/${album}/${part}.flac`;
  return {
    id: `local:${path}`, provider: "local", providerId: path, sourceUrl: "", localPath: path, title: `Part ${part}`,
    artist: "Casals", album, favorite: false, provenance: {
      source: "local file tags",
      embeddedClassical: { version: 1, work, movement: `Part ${part}`, movementNumber: part, movementTotal: 2, composers: [composer] },
    },
  };
}

const index = buildClassicalIndex(classicalEntries([
  tagged("Johann Sebastian Bach", "Cello Suite No. 1, BWV 1007", 1, "suites"),
  tagged("Bach, Johann Sebastian", "Cello Suite No. 2, BWV 1008", 1, "suites-2"),
  tagged("Ludwig van Beethoven", "Symphony No. 5, Op. 67", 1, "fifth"),
]));

describe("Composers tab automation targets", () => {
  it("resolves a composer by key or by any credited spelling, case and accents ignored", () => {
    expect(resolveClassicalTarget(index, { composerKey: "bach" })?.composer.name).toBe("Johann Sebastian Bach");
    expect(resolveClassicalTarget(index, { composerName: "johann sebastian BACH" })?.composer.key).toBe("bach");
    expect(resolveClassicalTarget(index, { composerName: "Ludwig van Beethóven" })?.composer.key).toBe("ludwig van beethoven");
    expect(resolveClassicalTarget(index, { composerName: "Mozart" })).toBeNull();
    expect(resolveClassicalTarget(index, { composerKey: "missing" })).toBeNull();
  });

  it("opens a work page under its composer, like the tab's own navigation", () => {
    const resolved = resolveClassicalTarget(index, { workKey: "bach|c:bwv 1007" })!;
    expect(resolved.composer.key).toBe("bach");
    expect(resolved.work?.title).toContain("Cello Suite No. 1");
    const state = classicalLibraryState({ ...initialLibraryBrowserState(), query: "old", scroll: 300 }, resolved);
    expect(state).toMatchObject({ tab: "works", composerKey: "bach", workKey: "bach|c:bwv 1007", query: "", scroll: 0, entity: null });
    const receipt = classicalPageReceipt(resolved);
    expect(receipt.composer).toEqual({ key: "bach", name: "Johann Sebastian Bach" });
    expect(receipt.works.map(work => work.catalogue)).toEqual(["BWV 1007", "BWV 1008"]);
    expect(receipt.work?.key).toBe("bach|c:bwv 1007");
    expect(resolveClassicalTarget(index, { workKey: "bach|c:bwv 9999" })).toBeNull();
  });
});

describe("settings-search automation targets", () => {
  it.each(["LAN server", "local network", "guest QR", "party"])("finds Devices & Sharing on web for %s", (query) => {
    expect(findSettings(query, false)).toContainEqual(expect.objectContaining({ target: "devices-sharing-title", category: "connections" }));
  });

  it("hides layout-specific settings on a phone and indexes the Now Playing display controls", () => {
    expect(findSettings("compact playback bar", false, false)).toContainEqual(expect.objectContaining({ target: "compact-playback-setting" }));
    expect(findSettings("compact playback bar", false, true)).toHaveLength(0);
    for (const appOnly of ["dj xml", "enrich playlist tracks", "browser companion", "assistant permissions"]) {
      expect(findSettings(appOnly, true)).toHaveLength(1);
      expect(findSettings(appOnly, true, false, true, false)).toHaveLength(0);
    }
    expect(findSettings("artwork background", false, true)).toContainEqual(expect.objectContaining({ target: "np-background-setting" }));
    expect(findSettings("hide controls", false, true)).toContainEqual(expect.objectContaining({ target: "np-hide-controls-setting" }));
    expect(findSettings("side by side", false, true)).toHaveLength(0);
  });

  it("finds the local sidebar setting in desktop settings and leaves the automation catalog unchanged", () => {
    const target = "appearance-hide-sidebar";
    expect(findSettings("hide sidebar", false)[0]?.target).toBe(target);
    const phoneMatches = findSettings("hide sidebar", false, true).map(row => row.target);
    expect(phoneMatches).not.toContain(target);
    // Playlist visibility is a separate account preference on phones.
    expect(phoneMatches).toContain("remote-account-title");
    const guest = pageCapabilities(true, null);
    expect(browserSettings(guest, false, false, false)?.some(row => row.target === target)).toBe(true);
    expect(browserSettings(guest, true, false, true)?.some(row => row.target === target)).toBe(false);
    expect(settingForTarget(target, true)).toBeNull();
  });

  it("focuses the font picker directly in the app and guest settings", () => {
    const guest = pageCapabilities(true, null);
    const target = "appearance-font";
    for (const phone of [true, false]) {
      expect(findSettings("interface font", false, phone)[0]?.target).toBe(target);
      expect(findSettings("condensed", false, phone)[0]?.target).toBe(target);
      expect(browserSettings(guest, phone, false, phone)?.some(row => row.target === target)).toBe(true);
    }
    expect(settingForTarget(target, true)).toBeNull();
  });

  it("lists navigate_ui targets in settings search order", () => {
    const navigate = commands.find(command => command.name === "navigate_ui");
    expect(navigate?.inputSchema.properties?.settingsTarget?.enum).toEqual(settingsSearchTargets.map(entry => entry.target));
  });

  it("finds Print and Rave themes and resolves the existing Print target to the shared choice", () => {
    const target = { category: "general", target: "appearance-print-theme" };
    expect(findSettings("print theme", false, true)[0]).toMatchObject(target);
    expect(settingForTarget(target.target, false)).toEqual(target);
    expect(settingForTarget(target.target, true)).toEqual(target);
    expect(settingsControlId(target.target)).toBe("appearance-theme");
    expect(findSettings("rave dark", false, true)[0]?.target).toBe("appearance-theme");
    expect(findSettings("okabe–ito", false, true)[0]?.target).toBe("appearance-theme");
  });

  it("names each target once, with its category, and respects desktop-only settings", () => {
    const targets = settingsSearchTargets.map(entry => entry.target);
    expect(new Set(targets).size).toBe(targets.length);
    expect(findSettings("missing files", false, true, false, false).map(item => item.target)).toContain("mark-missing-downloads-setting");
    expect(settingForTarget("mark-missing-downloads-setting", true)).toEqual({ target: "mark-missing-downloads-setting", category: "library" });
    expect(settingForTarget("library-catalog-filter-setting", true)).toEqual({ target: "library-catalog-filter-setting", category: "library" });
    expect(settingForTarget("backup-settings", false)).toBeNull();
    expect(settingForTarget("backup-settings", true)?.category).toBe("library");
    expect(settingForTarget("playlist-enrichment-setting", true)).toEqual({ target: "playlist-enrichment-setting", category: "library" });
    expect(settingForTarget("playlist-enrichment-setting", false)).toBeNull();
    expect(settingForTarget("no-such-setting", true)).toBeNull();
  });
});
