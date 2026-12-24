import { expect, it } from "vitest";
import { readPlaylistPages } from "./local-track-page";

it("reads a whole playlist page by page in its stored order", async () => {
  const all = Array.from({ length: 450 }, (_, i) => i);
  const asked: Record<string, unknown>[] = [];
  const pages = async (args: Record<string, unknown>) => {
    asked.push(args);
    const from = Number(args.offset);
    return { tracks: all.slice(from, from + Math.min(100, Number(args.limit))), total: all.length } as never;
  };
  expect(await readPlaylistPages<number>(pages, "mix")).toEqual(all);
  expect(asked[0]).toMatchObject({ view: "collections", collectionId: "mix", sortField: "sourceOrder", direction: "asc", offset: 0 });
  await expect(readPlaylistPages(async () => null, "mix")).rejects.toThrow("could not be read");
});
