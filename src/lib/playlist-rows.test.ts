import { describe, expect, it } from "vitest";
import { consistentPlaylistRows, entryToRemove, keptSelection, occurrenceRows, removeEntryBatches, restoreEntryBatches } from "./playlist-rows";
import { withDetails } from "./source-position";
import type { Track } from "./types";

const row = (id: string, position: number, entry?: string) => ({ id, title: id, provenance: { playlistPosition: position }, playlistEntryId: entry }) as unknown as Track;
const rows = (tracks: Track[], stored = true) => occurrenceRows(tracks, true, stored);

describe("selected playlist entries", () => {
  // The same song twice; the second copy is selected.
  const before = rows([row("a", 1, "one"), row("a", 2, "two"), row("b", 3, "three")]);
  const selected = [before[1]!.key];
  const removes = (after: ReturnType<typeof rows>) => keptSelection(selected, before, after).map(key => entryToRemove(after.find(item => item.key === key)));

  it("stay on their entry when copies are added, removed or moved above them", () => {
    const two = [{ trackId: "a", entryId: "two" }];
    expect(removes(rows([row("a", 1, "new"), row("a", 2, "one"), row("a", 3, "two"), row("b", 4, "three")]))).toEqual(two);
    expect(removes(rows([row("a", 1, "two"), row("b", 2, "three")]))).toEqual(two);
    expect(removes(rows([row("a", 1, "two"), row("a", 2, "one"), row("b", 3, "three")]))).toEqual(two);
  });
  it("are dropped with their entry, also when another copy is left", () => {
    expect(removes(rows([row("a", 1, "one"), row("b", 2, "three")]))).toEqual([]);
  });
  it("are known in filtered and sorted views", () => {
    const shown = rows([row("a", 9, "nine"), row("a", 4, "four")], false);
    expect(shown.map(entryToRemove)).toEqual([{ trackId: "a", entryId: "nine" }, { trackId: "a", entryId: "four" }]);
  });
  it("without entry ids are only kept while the list is the same", () => {
    const old = rows([row("a", 1), row("a", 2)]), key = [old[1]!.key];
    expect(entryToRemove(old[1])).toEqual({ trackId: "a", ordinal: 1 });
    expect(keptSelection(key, old, rows([row("a", 1), row("a", 2)]))).toEqual(key);
    expect(keptSelection(key, old, rows([row("a", 1), row("a", 2), row("a", 3)]))).toEqual([]);
    expect(entryToRemove(rows([row("a", 5)], false)[0])).toBeNull();
  });
  it("refuses single and batch ordinal fallback until overlapping pages are read again", () => {
    const first = [row("a", 1, "one"), row("b", 2, "b")];
    const next = [row("b", 3, "b"), row("a", 4, "two")];
    const mixed = [...first, ...next];
    expect(consistentPlaylistRows(mixed)).toBe(false);
    expect(rows(mixed).slice(1, 3).map(entryToRemove)).toEqual([null, null]);
    const missing = [...first, row("a", 3)];
    expect(consistentPlaylistRows(missing)).toBe(false);
    expect(entryToRemove(rows(missing)[2])).toBeNull();
    const fresh = [row("a", 1, "new"), row("a", 2, "one"), ...next];
    expect(consistentPlaylistRows(fresh)).toBe(true);
    expect(removes(rows(fresh))).toEqual([{ trackId: "a", entryId: "two" }]);
  });
  it("links guest batches and counts only the rows reported without track ids", async () => {
    const selected = rows(Array.from({ length: 501 }, (_, i) => row("a", i + 1, String(i))));
    const sent: (string | undefined)[] = [];
    const result = await removeEntryBatches("shared", selected, async (entries, previous) => {
      sent.push(previous);
      return { playlistId: "shared", removed: [{ requestIndex: entries.length - 1 }], undoToken: String(sent.length) };
    });
    expect(sent).toEqual([undefined, "1"]);
    expect(result.removedTracks).toEqual([selected[499]!.track, selected[500]!.track]);
    expect(result.undoTokens).toEqual(["1", "2"]);
  });
  it("restores all 5,001 selected entries within the request limit", async () => {
    const ids = Array.from({ length: 5001 }, (_, i) => String(i));
    const sent: string[][] = [];
    await restoreEntryBatches(ids, async batch => sent.push(batch));
    expect(sent).toEqual([ids.slice(0, 5000), ids.slice(5000)]);
  });
  it("retries only outstanding entries after the second Undo batch fails", async () => {
    const ids = Array.from({ length: 5001 }, (_, i) => String(i));
    const sent: string[][] = [];
    const restore = async (batch: string[]) => {
      sent.push(batch);
      if (sent.length === 2) throw new Error("interrupted");
    };
    await expect(restoreEntryBatches(ids, restore)).rejects.toThrow("interrupted");
    await restoreEntryBatches(ids, restore);
    expect(sent.map(batch => batch.length)).toEqual([5000, 1, 1]);
    expect(sent[2]).toEqual(["5000"]);
  });
  it("never sends the remaining batch by ordinal to a personal copy", async () => {
    const picked = rows(Array.from({ length: 501 }, (_, i) => row("a", i + 1, String(i))));
    const sent: unknown[][] = [];
    const result = await removeEntryBatches("source", picked, async entries => {
      sent.push(entries);
      return { playlistId: "copy", removed: entries };
    });
    expect(sent).toEqual([picked.slice(0, 500).map(entryToRemove)]);
    expect(result).toMatchObject({ currentId: "copy", removed: 500, stopped: true });
    expect(result.removedTracks).toEqual(picked.slice(0, 500).map(row => row.track));
  });
  it("keeps the first removal receipt when the next confirmation is cancelled", async () => {
    const picked = rows(Array.from({ length: 501 }, (_, i) => row(String(i), i + 1, String(i))));
    const result = await removeEntryBatches("list", picked, async entries => {
      if (entries.length === 1) throw Object.assign(new Error(), { code: "CANCELLED" });
      return { playlistId: "list", removed: entries, undoToken: "first" };
    });
    expect(result).toMatchObject({ removed: 500, undoTokens: ["first"] });
  });
  it("offers Undo only for confirmed removals, in stored order even for repeated songs", async () => {
    const picked = [before[2]!, before[1]!, before[0]!];
    for (const removed of [[entryToRemove(picked[0]), entryToRemove(picked[2])], [2, 0]]) {
      const result = await removeEntryBatches("list", picked, async () => ({ playlistId: "list", removed }));
      expect(result.removedTracks).toEqual([before[0]!.track, before[2]!.track]);
    }
  });
  it("never share an id: details of one copy leave the other's alone", () => {
    const [one, two] = [row("a", 1, "one"), row("a", 2, "two")];
    const updated = withDetails(two, { ...one, title: "New" });
    expect(updated).toMatchObject({ title: "New", playlistEntryId: "two", provenance: { playlistPosition: 2 } });
    expect(rows([one, { ...two, playlistEntryId: "one" }]).map(item => item.entryId)).toEqual([null, null]);
  });
});
