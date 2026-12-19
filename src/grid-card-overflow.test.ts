// @vitest-environment node
// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (name: string) => readFileSync(new URL(`./${name}`, import.meta.url), "utf8");
const card = read("CompactAlbumCard.svelte");
const browser = read("LibraryBrowser.svelte");

describe("grid card text never leaves the card", () => {
  it("clamps the shared album card title to two lines and the artist to one ellipsised line", () => {
    expect(card).toMatch(/\.album-title > strong \{[^}]*-webkit-line-clamp:2[^}]*overflow:hidden/);
    expect(card).toMatch(/\.album-artist \{[^}]*overflow:hidden[^}]*text-overflow:ellipsis[^}]*white-space:nowrap/);
    expect(card).toMatch(/\.album-copy \{[^}]*grid-template-columns:minmax\(0,1fr\)/);
  });
  it("clamps Library entity grid cards and meta lines", () => {
    expect(browser).toMatch(/\.entity-grid:not\(\.entity-list\) \.entity-card\{overflow:hidden\}/);
    expect(browser).toMatch(/\.entity-card>strong\{[^}]*-webkit-line-clamp:2/);
    expect(browser).toMatch(/\.album-card-meta\{[^}]*text-overflow:ellipsis;white-space:nowrap/);
  });
});
