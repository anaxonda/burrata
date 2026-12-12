import { expect, it } from "vitest";
import { groupPhoneResults, orderResults } from "./search-results";

const rows = ["track", "video", "album", "artist"].flatMap(kind =>
  ["2023-04-03", "invalid", "2020"].map((releaseDate, index) => ({
    kind, id: kind + index, title: kind + index, sourceId: index === 0 ? "bandcamp" : "youtube", data: { releaseDate },
  })));

it("reverses source order in each phone section independently", () => {
  const groups = groupPhoneResults(rows, "sourceOrder", "desc");
  expect(groups.map(group => group.name)).toEqual(["Tracks", "Albums", "Artists", "Online"]);
  for (const group of groups) expect(group.rows.map(row => row.id.slice(-1))).toEqual(["2", "1", "0"]);
});

it("orders dated cards within each section, preserving the input and leaving unknown dates last", () => {
  for (const direction of ["asc", "desc"] as const) {
    for (const group of groupPhoneResults(rows, "releaseDate", direction)) {
      expect(group.rows.map(row => row.id.slice(-1))).toEqual(direction === "asc" ? ["2", "0", "1"] : ["0", "2", "1"]);
    }
  }
  expect(orderResults(rows, "sourceOrder", "asc")[0]?.id).toBe("track0");
});
