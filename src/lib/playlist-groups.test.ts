import { describe, expect, it } from "vitest";
import { groupPlaylistsBySource, organizePlaylists } from "./playlist-groups";

describe("groupPlaylistsBySource", () => {
  const base = { sections: [{ id: "s1", name: "Gym" }], assignments: { c4: "s1" }, downloadsId: "dl", favoritesPlaylistId: "fav" };
  it("splits personal, folder, imported-by-source and local playlists like the sidebar", () => {
    const collections = [
      { id: "c1" }, { id: "c2", sourceProvider: "spotify" }, { id: "c3", sourceProvider: "Jellyfin" }, { id: "c4" },
      { id: "c5" }, { id: "dl" }, { id: "fav" }, { id: "c6", sourceProvider: "youtube" },
    ];
    const browserImports = [{ id: "i1", provider: "youtube", collectionId: "c6" }];
    const { groups, personal } = groupPlaylistsBySource({ ...base, collections, browserImports, localPlaylistIds: ["c5"] });
    expect(personal.map(item => item.id)).toEqual(["c1"]);
    const byId = Object.fromEntries(groups.map(group => [group.id, group]));
    expect(byId.spotify.rows.map(item => item.id)).toEqual(["c2"]);
    expect(byId.jellyfin.rows.map(item => item.id)).toEqual(["c3"]);
    expect(byId.youtube.rows).toEqual([{ id: "c6", collection: collections[7], imported: browserImports[0] }]);
    expect(byId.local.rows.map(item => item.id)).toEqual(["c5"]);
    // folder members, Downloads and Liked Songs never appear in any group
    const all = [...personal, ...groups.flatMap(group => group.rows)].map(item => item.id);
    expect(all).not.toContain("c4");
    expect(all).not.toContain("dl");
    expect(all).not.toContain("fav");
  });

  it("groups synced collections even without browser receipts or local mirror bindings", () => {
    const { groups, personal } = groupPlaylistsBySource({
      ...base,
      collections: [
        { id: "browser", sourceProvider: "youtube" },
        { id: "provider", sourceProvider: "spotify" },
        { id: "mirror", sourceProvider: "local" },
      ],
      browserImports: [],
      localPlaylistIds: [],
    });
    expect(personal).toEqual([]);
    expect(Object.fromEntries(groups.filter(group => group.count)
      .map(group => [group.id, group.rows.map(row => row.id)]))).toEqual({
        youtube: ["browser"], spotify: ["provider"], local: ["mirror"],
      });
  });

  it("orders source rows by the shared name and then ID when positions tie", () => {
    const collections = [
      { id: "z" }, { id: "b", name: "Edited Beta", sortName: "Shared title", sourceProvider: "spotify" },
      { id: "a" }, { id: "y", name: "Edited Alpha", sortName: "Shared title", sourceProvider: "spotify" },
      { id: "m" },
    ];
    const { groups, personal } = groupPlaylistsBySource({
      ...base, assignments: {}, collections: [...collections].reverse(), browserImports: [], localPlaylistIds: [],
    });
    expect(personal.map(item => item.id)).toEqual(["m", "a", "z"]);
    expect(groups.find(group => group.id === "spotify")!.rows.map(item => item.id)).toEqual(["b", "y"]);
  });
});


it("shares explicit root and folder order while keeping sidebar sections in charge", () => {
  const result = organizePlaylists([
    { id: "implicit" }, { id: "second" }, { id: "first" }, { id: "inside" }, { id: "section" },
  ], {
    folders: [{ id: "parent", name: "Parent", position: 0 }],
    playlists: [
      { collectionId: "implicit", position: 0 },
      { collectionId: "first", position: 1 }, { collectionId: "second", position: 2 },
      { collectionId: "inside", folderId: "parent", position: 1 },
      { collectionId: "section", folderId: "parent", position: 0 },
    ], orderedRootIds: ["first", "second"],
  }, [{ id: "existing", name: "Existing" }], { section: "existing" }, "downloads");
  expect(result.ordered.filter(item => !result.moved.has(item.id) && item.id !== "section").map(item => item.id)).toEqual(["first", "second", "implicit"]);
  expect(result.folderEntries.get("parent")).toEqual([{ id: "inside" }]);
});
