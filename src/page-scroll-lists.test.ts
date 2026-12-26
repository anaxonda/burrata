// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

it("lets every song list flow in the page, so its rows follow the page scroll", () => {
  const css: string = readFileSync("src/page-scroll.css", "utf8");
  const rule = css.match(/html\.page-scroll \.app-shell\.phone > main :is\(\s*\.track-scroll,([^{]*)\{([^}]*)\}/);
  expect(rule?.[1].split(",").map(part => part.trim())).toContain(".track-list-viewport");
  expect(rule?.[2]).toContain("max-height: none");
  expect(rule?.[2]).toContain("overflow: visible");
});

it("keeps the empty place of a filter docked in the header below the pinned search form", () => {
  const css: string = readFileSync("src/desktop-layout.css", "utf8");
  const rule = css.match(/\.sticky-toolbar:has\(> \.list-header-spacer\)[^{]*\{([^}]*)\}/);
  expect(rule?.[1]).toContain("position: static");
  expect(rule?.[1]).toContain("z-index: auto");
});

it("keeps the browser's scroll anchoring off lists that scroll with their page: it runs away as rows are swapped", () => {
  const source: string = readFileSync("src/TrackList.svelte", "utf8");
const page: string = readFileSync("src/page-scroll.css", "utf8");
  expect(page).toContain("html.page-scroll:has(.desktop-track-list, .track-list-viewport.virtualized):not(:has(.search-panel)) { overflow-anchor: none; }");
  // Not on the whole page: it keeps the row being read in place while search results arrive.
  expect(page.match(/html\.page-scroll \{([^}]*)\}/)?.[1]).not.toContain("overflow-anchor");
  expect(source.match(/\.virtualized\.external-scroll\{([^}]*)\}/)?.[1]).toContain("overflow-anchor:none");
});
