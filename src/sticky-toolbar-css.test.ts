// @vitest-environment node
// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (path: string): string => readFileSync(new URL(path, import.meta.url), "utf8");

describe("every sticky toolbar", () => {
  it("compensates for the scroll container's padding so list rows never show through above it", () => {
    const base = /\n\.sticky-bar, \.sticky-toolbar,[^{]*\{[^}]*\}/.exec(read("./style.css"))?.[0] ?? "";
    expect(base).toMatch(/top:\s*calc\(-1 \* var\(--sticky-bleed, 0px\)\)/);
    expect(base).toMatch(/padding-block:\s*calc\(var\(--sticky-pad, 0px\) \+ var\(--sticky-bleed, 0px\)\)/);
  });
});

describe("desktop sticky track toolbars", () => {
  const css = read("./desktop-layout.css");
  const bar = /section \.sticky-toolbar\.compact-track-filter-bar \{[^}]*\}/.exec(css)?.[0] ?? "";
  it("offsets by the scroll container's padding so nothing shows above the bar, and is opaque", () => {
    expect(bar).toMatch(/top:\s*calc\(-1 \* var\(--sticky-bleed, 0px\)\)/);
    expect(bar).toMatch(/background:\s*var\(--panel/);
  });
  it("keeps the toolbar on one line with the Filters button centred", () => {
    expect(bar).toMatch(/flex-wrap:\s*nowrap/);
  });
  it("lets an unpadded scroller (remote playlist detail) opt out of the offset", () => {
    expect(read("./RemotePlaylistDetail.svelte")).toMatch(/\.remote-playlist-detail \{ --sticky-bleed:0px;/);
  });
  it("pins the album filter to the unpadded top and covers the inline gutters in either scroller", () => {
    const album = read("./AlbumDetailView.svelte");
    const owned = /\.album-detail\.owns-scroll \{[^}]*\}/.exec(album)?.[0] ?? "";
    const embedded = /\.album-detail:not\(\.owns-scroll\) \{[^}]*\}/.exec(album)?.[0] ?? "";
    const bar = /\n\.sticky-bar, \.sticky-toolbar,[^{]*\{[^}]*\}/.exec(read("./style.css"))?.[0] ?? "";
    expect(album).toContain("<StickyBar");
    expect(album).toMatch(/\.album-detail \{ --sticky-inset: var\(--album-filter-inset\); \}/);
    expect(owned).toMatch(/padding-block-start:\s*0;/);
    expect(owned).toMatch(/--album-filter-inset:\s*var\(--album-padding-inline\)/);
    expect(embedded).toMatch(/padding:\s*0;/);
    expect(embedded).toMatch(/--album-filter-inset:\s*var\(--library-inline-inset,/);
    expect(bar).toMatch(/position:\s*sticky;/);
    expect(bar).toMatch(/margin-inline:\s*calc\(-1 \* var\(--sticky-inset, 0px\)\)/);
    expect(bar).toMatch(/padding-inline:\s*var\(--sticky-inset, 0px\)/);
    expect(bar).toMatch(/background:\s*var\(--list-bar-bg, var\(--base,/);
  });
  it("sizes the shared filter field like the bare input it replaced", () => {
    expect(css).toMatch(/compact-track-filter-bar > \.list-filter/);
    expect(css).toMatch(/\.table-tools\.compact-tools > \.list-filter/);
  });
  it("keeps playlist search sticky below the banner and collapses idle actions", () => {
    const app = read("./App.svelte");
    expect(app).toMatch(/else if playlistHeroVisible\}\s*<h1 class="sr-only">.*<\/h1>/);
    const sticky = /\{#if playlistHeroVisible\}\s*<div class="playlist-scroll-search sticky-toolbar"[^>]*>\s*\{@render listSearch\(\)\}\s*<\/div>/.exec(app);
    const banner = app.indexOf('class="playlist-hero-name"');
    expect(banner).toBeGreaterThanOrEqual(0);
    expect(sticky?.index ?? -1).toBeGreaterThan(banner);
    expect(css).toMatch(/\.table-tools\.selection-only \{[^}]*height: 0;[^}]*padding: 0;/);
    expect(app).not.toContain("playlistFiltersHeight");
  });
  it("matches the padding of the album page container", () => {
    expect(read("./AlbumDetailView.svelte")).toMatch(/\.album-detail\{[^}]*padding:1rem/);
  });
});

describe("main content focus frame", () => {
  it("is not drawn for programmatic focus, only after the skip link", () => {
    const css = read("./style.css");
    expect(css).toMatch(/#main-content:focus-visible \{ outline: none; \}/);
    expect(css).toMatch(/#main-content\[data-skipped\]:focus-visible \{ outline: 2px solid var\(--accent\)/);
    expect(read("./App.svelte")).toContain('setAttribute("data-skipped"');
  });
});

describe("a filter bar whose toolbar does the sticking, or that does not stick at all", () => {
  it("is never position: relative, which would move it down by the status bar height, over the count below it", () => {
    expect(read("./page-scroll.css")).toMatch(/\.list-header:not\(\.compact, \.docked\)[^{]*\{ top: var\(--sai-top\); \}/);
    for (const file of ["./ArtistPage.svelte", "./ArtistHistory.svelte", "./ListHeader.svelte", "./player.css", "./style.css", "./phone-layout.css", "./page-scroll.css"])
      expect([...read(file).matchAll(/([^{}]*\.list-header\)?) *\{([^}]*)\}/g)].filter(rule => /position:\s*relative/.test(rule[2]!)).map(rule => rule[1]!.trim()), file).toEqual([]);
  });
  it("sticks below the status bar with its whole toolbar on artist, album and playlist pages", () => {
    expect(read("./page-scroll.css")).toContain("html.page-scroll .app-shell.phone.phone > main [data-hero-row][data-hero-row] { top: var(--sai-top); }");
  });
});
