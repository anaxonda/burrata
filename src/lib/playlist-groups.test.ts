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
    expect(byId.spotify.collections.map(item => item.id)).toEqual(["c2"]);
    expect(byId.jellyfin.collections.map(item => item.id)).toEqual(["c3"]);
    expect(byId.youtube.imports.map(item => item.collectionId)).toEqual(["c6"]);
    expect(byId.youtube.collections).toEqual([]);
    expect(byId.local.collections.map(item => item.id)).toEqual(["c5"]);
    // folder members, Downloads and Liked Songs never appear in any group
    const all = [...personal, ...groups.flatMap(group => group.collections)].map(item => item.id);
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
      .map(group => [group.id, group.collections.map(collection => collection.id)]))).toEqual({
        youtube: ["browser"], spotify: ["provider"], local: ["mirror"],
      });
  });

  it("keeps the sidebar's order: the collection order, never re-sorted, within every group", () => {
    const collections = [{ id: "z" }, { id: "b", sourceProvider: "spotify" }, { id: "a" }, { id: "y", sourceProvider: "spotify" }, { id: "m" }];
    const { groups, personal } = groupPlaylistsBySource({ ...base, assignments: {}, collections, browserImports: [], localPlaylistIds: [] });
    expect(personal.map(item => item.id)).toEqual(["z", "a", "m"]);
    expect(groups.find(group => group.id === "spotify")!.collections.map(item => item.id)).toEqual(["b", "y"]);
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
