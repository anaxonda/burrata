// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { downloadAvailabilityOf, lengthBounds, activeCount, applyFilters, chooseSort, countLabel, defaultState, describe as describeState, filterCount, inLength, isDefault, loadState, sanitize, saveAsDefaultForAll, saveState, toggleShow, type ListFilterSpec } from "./list-filters";

const spec: ListFilterSpec = {
  id: "t", sorts: [{ id: "recent" }, { id: "title" }, { id: "plays" }], defaultSort: "recent", defaultDir: "desc",
  show: ["liked", "downloaded", "not-downloaded"], sources: [{ id: "spotify", label: "Spotify" }, { id: "local", label: "Library" }], length: true,
  groups: ["none", "album"], extras: [{ id: "kind", label: "Kind", section: "type", none: "", choices: [{ id: "", label: "All" }, { id: "a", label: "A" }] }],
};
type Row = { t: string; liked: boolean; dl: boolean; src: string; s: number; plays: number; kind: string };
const rows: Row[] = [
  { t: "b", liked: true, dl: true, src: "spotify", s: 120, plays: 1, kind: "a" },
  { t: "a", liked: false, dl: false, src: "local", s: 400, plays: 5, kind: "b" },
  { t: "c", liked: true, dl: false, src: "local", s: 1500, plays: 3, kind: "a" },
];
const adapter = { liked: (r: Row) => r.liked, downloaded: (r: Row) => r.dl, source: (r: Row) => r.src, seconds: (r: Row) => r.s, extra: { kind: (r: Row, v: string) => r.kind === v },
  compare: { title: (a: Row, b: Row) => a.t.localeCompare(b.t), plays: (a: Row, b: Row) => a.plays - b.plays } };

describe("list-filters", () => {
  beforeEach(() => { const m = new Map<string, string>(); vi.stubGlobal("localStorage", { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => m.set(k, v), removeItem: (k: string) => m.delete(k) }); });
  it("defaults are inactive", () => {
    const s = defaultState(spec);
    expect(s).toMatchObject({ sort: "recent", dir: "desc", show: [], length: "", group: "none", extras: { kind: "" } });
    expect(activeCount(spec, s)).toBe(0); expect(isDefault(spec, s)).toBe(true);
  });
  it("applies show, source, length, extras and sort", () => {
    const s = defaultState(spec);
    expect(applyFilters(rows, spec, { ...s, show: ["liked"] }, adapter).map(r => r.t)).toEqual(["b", "c"]);
    expect(applyFilters(rows, spec, toggleShow({ ...s, show: ["downloaded"] }, "not-downloaded"), adapter).map(r => r.t)).toEqual(["a", "c"]);
    expect(applyFilters(rows, spec, { ...s, sources: ["local"] }, adapter)).toHaveLength(2);
    expect(applyFilters(rows, spec, { ...s, length: "set" }, adapter).map(r => r.t)).toEqual(["c"]);
    expect(applyFilters(rows, spec, { ...s, extras: { kind: "a" } }, adapter)).toHaveLength(2);
    expect(applyFilters(rows, spec, { ...s, sort: "plays", dir: "desc" }, adapter).map(r => r.t)).toEqual(["a", "c", "b"]);
    expect(applyFilters(rows, spec, { ...s, sort: "title", dir: "asc" }, adapter).map(r => r.t)).toEqual(["a", "b", "c"]);
  });
  it("length presets", () => { expect(inLength(100, "short")).toBe(true); expect(inLength(180, "short")).toBe(false); expect(inLength(180, "medium")).toBe(true); expect(inLength(null, "set")).toBe(false); expect(inLength(null, "")).toBe(true); });
  it("describes active state and clears chips", () => {
    let s = chooseSort({ ...defaultState(spec), show: ["liked"], sources: ["spotify"] }, "plays");
    const chips = describeState(spec, s);
    expect(chips.map(c => c.label)).toEqual(["Sorted: Plays on service ↓", "Liked", "Spotify"]);
    expect(activeCount(spec, s)).toBe(3); expect(filterCount(spec, s)).toBe(2);
    s = chips[1].clear(s); expect(s.show).toEqual([]);
    expect(filterCount(spec, chooseSort(defaultState(spec), "title"))).toBe(0);
  });
  it("bridges presets and show flags to the older page variables", () => {
    expect(lengthBounds("")).toEqual({ min: "", max: "" });
    expect(lengthBounds("short")).toEqual({ min: "", max: "3:00" });
    expect(lengthBounds("set")).toEqual({ min: "20:00", max: "" });
    expect(downloadAvailabilityOf({ ...defaultState(spec), show: ["not-downloaded"] })).toBe("not-downloaded");
    expect(downloadAvailabilityOf(defaultState(spec))).toBe("all");
  });
  it("counts", () => { expect(countLabel(312)).toBe("312 tracks"); expect(countLabel(1, "note")).toBe("1 note"); });
  it("persists per list and shares only presentation as default", () => {
    saveState(spec, { ...defaultState(spec), show: ["liked"], sort: "title", dir: "asc" });
    expect(loadState(spec)).toMatchObject({ show: ["liked"], sort: "title", dir: "asc" });
    saveAsDefaultForAll({ ...defaultState(spec), sort: "plays", dir: "asc", show: ["liked"] });
    const other: ListFilterSpec = { ...spec, id: "other" };
    expect(loadState(other)).toMatchObject({ sort: "plays", dir: "asc", show: [] });
  });
  it("sanitizes foreign values", () => {
    const s = sanitize(spec, { sort: "bogus", show: ["liked", "x" as never], length: "nope" as never, extras: { kind: "zzz" } });
    expect(s).toMatchObject({ sort: "recent", show: ["liked"], length: "", extras: { kind: "" } });
    expect(sanitize(spec, "junk" as never)).toEqual(defaultState(spec));
  });
});

it("saves nothing for a list whose choices last only while it is open", () => {
  const spec = { id: "unsaved-list", unsaved: true, sorts: [{ id: "title" as const }] };
  saveState(spec, { ...defaultState(spec), dir: "desc" });
  expect(loadState(spec).dir).toBe("asc");
});
