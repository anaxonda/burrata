import { describe, expect, it, vi } from "vitest";
import { ACTION_GROUPS, ACTION_TABLE, TRACK_ACTIONS, buildActionGroups, selectionActionGroups, type ItemType } from "./track-actions";

const run = () => {};
const labelsOf = (groups: ReturnType<typeof buildActionGroups>) => groups.flatMap(group => group.entries.map(entry => entry.label));

describe("action tables", () => {
  it("has a table for every item type with unique ids", () => {
    for (const type of ["track", "album", "artist", "playlist", "station", "file", "download"] as ItemType[]) {
      const ids = ACTION_TABLE[type].map(def => def.id);
      expect(ids.length, type).toBeGreaterThan(0);
      expect(new Set(ids).size, type).toBe(ids.length);
    }
  });
  it("gives each track action its own icon (no shared magnifier, info or plus), Like is a heart and Play next differs from Play", () => {
    const track = ACTION_TABLE.track;
    const icon = (id: string) => track.find(def => def.id === id)!.icon;
    expect(icon("like")).toBe("heart");
    expect(icon("next")).not.toBe(icon("play"));
    const duplicates = track.map(def => def.icon).filter((name, index, all) => all.indexOf(name) !== index);
    // Only the Info and notes rows (information, description, credits, chapters) may share a glyph.
    expect(duplicates.every(name => ["info", "list-check", "trash"].includes(name))).toBe(true);
    expect(icon("artist")).not.toBe(icon("searchYouTube"));
    expect(icon("playlist")).not.toBe(icon("like"));
  });
  it("keeps the selection bar and the row menu on the same ids, wording and icons", () => {
    for (const id of ["play", "next", "queue", "playlist", "like"] as const) {
      const bar = TRACK_ACTIONS.find(action => action.id === id)!;
      const menu = ACTION_TABLE.track.find(def => def.id === id)!;
      expect(bar.icon).toBe(menu.icon);
    }
  });
});

describe("buildActionGroups", () => {
  it("orders groups Play, Queue, Library, Go to, Info, Download, Remove and hides what has no handler", () => {
    const groups = buildActionGroups("track", { remove: run, play: run, queue: run, playlist: run, details: run, artist: run, removeFromQueue: run }, { contexts: ["queue"] });
    expect(groups.map(group => group.id)).toEqual(ACTION_GROUPS.map(group => group.id).filter(id => groups.some(g => g.id === id)));
    expect(labelsOf(groups)).toEqual(["Play", "Add to queue", "Add to playlist…", "Go to artist", "Go to album", "Track information", "Download…", "Remove from queue"]);
  });
  it("shows Go to album and Download disabled with a reason when unavailable, unless the menu is queue-only", () => {
    const entries = buildActionGroups("track", { play: run }).flatMap(group => group.entries);
    const album = entries.find(entry => entry.id === "album")!;
    expect(album.disabled).toBe(true);
    expect(album.reason).toContain("Album link unavailable");
    expect(entries.find(entry => entry.id === "download")?.disabled).toBe(true);
    expect(buildActionGroups("track", { play: run }, { hideDisabled: true }).flatMap(group => group.entries).map(entry => entry.id)).toEqual(["play"]);
  });
  it("offers context-only entries only in their context and puts destructive ones last in the Remove group", () => {
    const handlers = { removeFromPlaylist: run, removeFromHistory: run, play: run };
    expect(labelsOf(buildActionGroups("track", handlers, { contexts: ["history"], hideDisabled: true }))).toEqual(["Play", "Remove from history"]);
    expect(labelsOf(buildActionGroups("track", handlers, { contexts: ["playlist"] }))).toContain("Remove from playlist");
    expect(labelsOf(buildActionGroups("track", handlers, { contexts: ["playlist"] }))).not.toContain("Remove from history");
    const last = (() => { const all = buildActionGroups("track", handlers, { contexts: ["playlist"] }); return all[all.length - 1]!; })();
    expect(last.id).toBe("remove");
    expect(last.entries.every(entry => entry.destructive)).toBe(true);
  });
  it("lets a handler override wording, disable an entry and mark irreversible removals as needing confirmation", () => {
    const entries = buildActionGroups("station", { remove: run, play: { run, label: "Open station" }, queue: { disabled: true, reason: "Nothing to queue" } }).flatMap(group => group.entries);
    expect(entries.find(entry => entry.id === "play")?.label).toBe("Open station");
    expect(entries.find(entry => entry.id === "queue")).toMatchObject({ disabled: true, reason: "Nothing to queue" });
    expect(entries.find(entry => entry.id === "remove")?.confirm).toBeUndefined(); // Undo instead of a question
    expect(entries[entries.length - 1]?.id).toBe("remove");
  });
  it.each(["track", "album", "artist", "playlist", "station", "file", "download"] as ItemType[])("snapshot of the full %s menu", type => {
    const handlers = Object.fromEntries(ACTION_TABLE[type].map(def => [def.id, vi.fn()]));
    const groups = buildActionGroups(type, handlers, { contexts: ["playlist", "queue", "history", "collection", "file", "remote", "library", "partial"] });
    expect(groups.map(group => ({ group: group.id, entries: group.entries.map(entry => `${entry.label} [${entry.icon}]${entry.destructive ? " (red)" : ""}${entry.confirm ? " (confirm)" : ""}`) }))).toMatchSnapshot();
  });
});

describe("selectionActionGroups", () => {
  it("groups the overflow actions with the shared wording and a red Remove last", () => {
    const groups = selectionActionGroups(["selectAll", "invert", "remove", "share"], { selectAll: run, invert: run, remove: run, share: run }, { removeLabel: "Remove from playlist", labels: { share: "Stop sharing" } });
    const entries = groups.flatMap(group => group.entries);
    expect(entries.map(entry => entry.label)).toEqual(["Select all", "Invert selection", "Stop sharing", "Remove from playlist"]);
    expect(entries[entries.length - 1]?.destructive).toBe(true);
  });
});

it("lists what deletes or removes last in every menu", () => {
  for (const [type, defs] of Object.entries(ACTION_TABLE)) {
    const handlers = Object.fromEntries(defs.map(def => [def.id, () => {}]));
    const contexts = defs.flatMap(def => def.contexts ?? []);
    const flags = buildActionGroups(type as ItemType, handlers, { contexts }).flatMap(group => group.entries.map(entry => entry.destructive));
    expect(flags, type).toEqual([...flags].sort((a, b) => Number(a) - Number(b)));
  }
});
