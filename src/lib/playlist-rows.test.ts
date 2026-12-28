import { describe, expect, it } from "vitest";
import { entryToRemove, keptSelection, occurrenceRows } from "./playlist-rows";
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
  it("never share an id: details of one copy leave the other's alone", () => {
    const [one, two] = [row("a", 1, "one"), row("a", 2, "two")];
    const updated = withDetails(two, { ...one, title: "New" });
    expect(updated).toMatchObject({ title: "New", playlistEntryId: "two", provenance: { playlistPosition: 2 } });
    expect(rows([one, { ...two, playlistEntryId: "one" }]).map(item => item.entryId)).toEqual([null, null]);
  });
});
