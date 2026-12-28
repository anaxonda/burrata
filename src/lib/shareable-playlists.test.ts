import { expect, it } from "vitest";
import { shareablePlaylists } from "./shareable-playlists";

const rows = ["mine", "favorites", "liked", "history", "system:x", "00000000-0000-4000-8000-000000000001", "chart"].map((id) => ({ id, name: id, trackCount: 1 }));

it("offers no playlist that the server would silently leave out", async () => {
  const answers: Record<string, unknown> = { list_collections: rows, get_playlist_preferences: { favoritesPlaylistId: "liked" }, list_browser_imports: [{ collectionId: "chart" }] };
  expect((await shareablePlaylists(async (tool) => answers[tool] as never))!.map((row) => row.id)).toEqual(["mine"]);
});

it("still lists playlists when the other two reads fail", async () => {
  const read = async (tool: string) => { if (tool !== "list_collections") throw new Error("no"); return rows as never; };
  expect((await shareablePlaylists(read))!.map((row) => row.id)).toEqual(["mine", "liked", "chart"]);
});
