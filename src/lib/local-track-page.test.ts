import { describe, expect, it } from "vitest";
import { dispatchLocalTrackPage, usesLibrarySearch } from "./local-track-page";

describe("library text search", () => {
  it("routes a plain Library query through search_library and keeps other views on the exact list", async () => {
    const calls: Array<[string, Record<string, unknown>]> = [];
    const call = async <R,>(command: string, args: Record<string, unknown>) => { calls.push([command, args]); return (command === "search_library" ? { items: [{ id: "t" }], total: 8 } : { tracks: [], total: 0 }) as R; };
    const page = await dispatchLocalTrackPage<{ id: string }>(call, { view: "library", query: " interstellar ", sortField: "sourceOrder", direction: "asc", availability: "all", provider: "all", limit: 50, offset: 100 });
    expect(calls[0]).toEqual(["search_library", { query: "interstellar", limit: 50, offset: 100 }]);
    expect(page).toMatchObject({ tracks: [{ id: "t" }], total: 8 });
    await dispatchLocalTrackPage(call, { view: "library", query: "x", sortField: "title", limit: 50, offset: 0 });
    await dispatchLocalTrackPage(call, { view: "collections", collectionId: "c", query: "x", limit: 50, offset: 0 });
    await dispatchLocalTrackPage(call, { view: "library", query: "", limit: 50, offset: 0 });
    expect(calls.slice(1).map(([command]) => command)).toEqual(["list_tracks_page", "list_tracks_page", "list_tracks_page"]);
    expect(usesLibrarySearch({ view: "library", query: "a", hasNote: true })).toBe(false);
  });
});
