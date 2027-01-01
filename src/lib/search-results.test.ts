import { describe, expect, it } from "vitest";
import { currentKind, discoveryTypeItems, keepPlaces, MUSIC_DISCOVERY_TYPES, orderResults, resultSections, resultType, sourceKindsOf } from "./search-results";
import type { SearchRow } from "../SearchPanel.svelte";

it("groups music filters in Search and keeps adjacent discovery pages together", () => {
  const allowed = ["concerts", "works"] as const;
  const music = MUSIC_DISCOVERY_TYPES.map(item => item.id);
  expect(discoveryTypeItems(MUSIC_DISCOVERY_TYPES, allowed, "music").map(item => item.id))
    .toEqual([...music, "concerts", "works"]);
  expect(discoveryTypeItems(MUSIC_DISCOVERY_TYPES, allowed).map(item => item.id))
    .toEqual(["all", "concerts", "works", ...music.slice(1)]);
  expect(discoveryTypeItems(MUSIC_DISCOVERY_TYPES, [], "music")).toEqual(MUSIC_DISCOVERY_TYPES);
});

const rows = ["track", "video", "album", "artist"].flatMap(kind =>
  ["2023-04-03", "invalid", "2020"].map((releaseDate, index) => ({
    kind, id: kind + index, title: kind + index, sourceId: index === 0 ? "bandcamp" : "youtube", data: { releaseDate },
  })));
const single = (list: SearchRow[]) => [{ id: "all", name: "All", rows: list }];

it("reverses source order in each section independently", () => {
  const sections = resultSections(single(rows), { direction: "desc" });
  expect(sections.map(section => section.name)).toEqual(["Tracks", "Albums", "Artists", "Videos"]);
  for (const section of sections) expect(section.rows.map(row => row.id.slice(-1))).toEqual(["2", "1", "0"]);
});

it("orders dated cards within each section, preserving the input and leaving unknown dates last", () => {
  for (const direction of ["asc", "desc"] as const) {
    for (const section of resultSections(single(rows), { field: "releaseDate", direction })) {
      expect(section.rows.map(row => row.id.slice(-1))).toEqual(direction === "asc" ? ["2", "0", "1"] : ["0", "2", "1"]);
    }
  }
  expect(orderResults(rows, "sourceOrder", "asc")[0]?.id).toBe("track0");
});

describe("result types", () => {
  it("gives every row a type and asks the sources for everything the type holds", () => {
    expect(["track", "album", "artist", "playlist", "video", "set", "channel", "profile", "something-new"].map(kind => resultType({ kind })))
      .toEqual(["tracks", "albums", "artists", "playlists", "videos", "videos", "channels", "channels", "videos"]);
    expect(sourceKindsOf("videos")).toEqual(["video", "set"]);
    expect(sourceKindsOf("channels")).toEqual(["channel", "profile"]);
  });
  it("understands the names older versions saved", () => {
    expect(["profiles", "sets", "online", "tracks", "all", "nonsense"].map(currentKind)).toEqual(["channels", "videos", "videos", "tracks", "all", "all"]);
  });
});

describe("rows of several sources", () => {
  const row = (sourceId: string, n: number): SearchRow => ({ id: `${sourceId}${n}`, kind: "track", sourceId, title: `${sourceId}${n}` });
  const list = (sourceId: string, count: number) => Array.from({ length: count }, (_, n) => row(sourceId, n));
  const source = (id: string, count: number) => ({ id, name: id.toUpperCase(), rows: list(id, count) });
  const ids = (list: SearchRow[]) => list.map(item => item.id);

  it("mixes the sources, or lists them one by one when grouped", () => {
    expect(ids(resultSections([source("a", 3), source("b", 1)])[0]!.rows)).toEqual(["a0", "b0", "a1", "a2"]);
    const grouped = resultSections([source("a", 2), source("b", 1), source("c", 0)], { bySource: true })[0]!;
    expect(grouped.groups!.map(group => [group.name, ids(group.rows)])).toEqual([["A", ["a0", "a1"]], ["B", ["b0"]]]);
    expect(ids(grouped.rows)).toEqual(["a0", "a1", "b0"]);
  });
  it("puts late answers after the rows a person is looking at", () => {
    const places = new Map<string, number>();
    const show = (hold: boolean, sources: ReturnType<typeof source>[]) =>
      ids(resultSections(sources, { arrange: list => keepPlaces(list, places, hold, item => item.id) })[0]!.rows);
    expect(show(false, [source("b", 2)])).toEqual(["b0", "b1"]);
    expect(show(true, [source("a", 2), source("b", 2)])).toEqual(["b0", "b1", "a0", "a1"]);
    expect(show(true, [source("a", 3), source("b", 2)])).toEqual(["b0", "b1", "a0", "a1", "a2"]);
  });
});
