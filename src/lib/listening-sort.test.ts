import { describe, expect, it } from "vitest";
import { chooseSort, defaultState, type ListFilterSpec } from "./list-filters";
import { isListeningSort, LISTENING_SORTS } from "./listening-sort";
import { organizePlaylists } from "./playlist-groups";
import { sortDirectionLabels, sortGroupOf } from "./sort-menu";
import { sortTracks } from "./track-sort";
import type { Track } from "./types";

describe("listening sorts", () => {
  it("start newest or most played first", () => {
    const spec: ListFilterSpec = { id: "t-listening", sorts: [{ id: "title" }, ...LISTENING_SORTS] };
    for (const id of ["lastPlayed", "myPlays"]) {
      expect(isListeningSort(id)).toBe(true);
      expect(chooseSort(defaultState(spec), id).dir).toBe("desc");
      expect(sortDirectionLabels(id).defaultDir).toBe("desc");
    }
    expect(sortDirectionLabels("dateAdded").defaultDir).toBe("desc");
    expect([sortGroupOf("lastPlayed"), sortGroupOf("myPlays")]).toEqual(["Dates", "Popularity"]);
  });

  it("keep the server's order in the browser", () => {
    const tracks = ["b", "a", "c"].map(id => ({ id, title: id }) as Track);
    expect(sortTracks(tracks, "lastPlayed" as never, "desc").map(track => track.id)).toEqual(["b", "a", "c"]);
  });

  it("order playlists within their groups", () => {
    const collections = ["a", "b", "c", "d"].map(id => ({ id }));
    const organization = { folders: [], playlists: [{ collectionId: "a", position: 0 }], orderedRootIds: ["a"] };
    const sorted = organizePlaylists(collections, organization, [], {}, "downloads", undefined, ["c", "b", "a", "d"]);
    expect(sorted.ordered.map(item => item.id)).toEqual(["c", "b", "a", "d"]);
    expect(sorted.compareIds("c", "a")).toBeLessThan(0);
    const manual = organizePlaylists(collections, organization, [], {}, "downloads");
    expect(manual.ordered[0].id).toBe("a");
  });
});
