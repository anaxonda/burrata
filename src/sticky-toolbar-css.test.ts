// @vitest-environment node
// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (path: string): string => readFileSync(new URL(path, import.meta.url), "utf8");

describe("desktop sticky track toolbars", () => {
  const css = read("./desktop-layout.css");
  const bar = /section \.sticky-toolbar\.compact-track-filter-bar \{[^}]*\}/.exec(css)?.[0] ?? "";
  it("offsets by the scroll container's padding so nothing shows above the bar, and is opaque", () => {
    expect(bar).toMatch(/top:\s*calc\(-1 \* var\(--sticky-bleed, 1rem\)\)/);
    expect(bar).toMatch(/background:\s*var\(--panel/);
  });
  it("keeps the toolbar on one line with the Filters button centred", () => {
    expect(bar).toMatch(/flex-wrap:\s*nowrap/);
    expect(css).toMatch(/\.compact-track-filter-bar > \.duration-filter \{ align-self: center; \}/);
  });
  it("lets an unpadded scroller (remote playlist detail) opt out of the offset", () => {
    expect(read("./RemotePlaylistDetail.svelte")).toMatch(/\.remote-playlist-detail \{ --sticky-bleed:0px;/);
  });
  it("a scroller that owns its scroll and has no top padding opts out of the offset too", () => {
    expect(read("./AlbumDetailView.svelte")).toMatch(/\.album-detail\.owns-scroll \{[^}]*--sticky-bleed: 0px;[^}]*padding-block-start: 0;/);
  });
  it("sizes the shared filter field like the bare input it replaced", () => {
    expect(css).toMatch(/compact-track-filter-bar > \.list-filter/);
    expect(css).toMatch(/\.table-tools\.compact-tools > \.list-filter/);
    expect(css).toMatch(/playlist-pinned-tools > \.list-filter/);
  });
  it("matches the padding of the album page container", () => {
    expect(read("./AlbumDetailView.svelte")).toMatch(/\.album-detail\{[^}]*padding:1rem/);
  });
});
