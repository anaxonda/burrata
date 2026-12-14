import { describe, expect, it } from "vitest";
import { dispatchLocalTrackPage, usesLibrarySearch } from "./local-track-page";

describe("library text search", () => {
  const exact = { tracks: [], total: 0 };
  const run = async (args: Record<string, unknown>, found: unknown) => {
    const calls: string[] = [];
    const call = async <R,>(command: string) => { calls.push(command); if (command === "search_library") { if (found instanceof Error) throw found; return found as R; } return exact as R; };
    return { page: await dispatchLocalTrackPage<{ id: string }>(call, args), calls };
  };
  const plain = { view: "library", query: " interstellar ", sortField: "sourceOrder", direction: "asc", availability: "all", provider: "all", limit: 200, offset: 0 };
  it("retries an empty plain query through search_library", async () => {
    const { page, calls } = await run(plain, { items: [{ id: "t" }], total: 8 });
    expect(calls).toEqual(["list_tracks_page", "search_library"]);
    expect(page).toMatchObject({ tracks: [{ id: "t" }], total: 8 });
  });
  it("keeps the exact answer when the search finds nothing, fails, or the request has other filters", async () => {
    expect((await run(plain, { items: [], total: 0 })).page).toEqual(exact);
    expect((await run(plain, new Error("x"))).page).toEqual(exact);
    expect((await run({ ...plain, sortField: "title" }, { items: [{ id: "t" }], total: 1 })).calls).toEqual(["list_tracks_page"]);
    expect((await run({ ...plain, view: "collections", collectionId: "c" }, undefined)).calls).toEqual(["list_tracks_page"]);
    expect((await run({ ...plain, query: "" }, undefined)).calls).toEqual(["list_tracks_page"]);
    expect(usesLibrarySearch({ view: "library", query: "a", hasNote: true })).toBe(false);
  });
});
