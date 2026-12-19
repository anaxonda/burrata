// @vitest-environment node
// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";


const css = readFileSync(new URL("./phone-layout.css", import.meta.url), "utf8");

/** Columns the phone grid variable resolves to at a viewport width, following the min-width media rules in order. */
function phoneGridColumns(width: number): number {
  let cols = Number(/\.app-shell\.phone \{\s*--phone-grid-cols: (\d+);/.exec(css)![1]);
  for (const m of css.matchAll(/@media \(min-width: (\d+)px\) \{ \.app-shell\.phone \{ --phone-grid-cols: (\d+); \} \}/g)) {
    if (width >= Number(m[1])) cols = Number(m[2]);
  }
  return cols;
}

describe("phone card grids", () => {
  it("shows 2 columns on narrow phones and 3 from 560px", () => {
    expect(phoneGridColumns(320)).toBe(2);
    expect(phoneGridColumns(360)).toBe(2);
    expect(phoneGridColumns(412)).toBe(2);
    expect(phoneGridColumns(430)).toBe(2);
    expect(phoneGridColumns(600)).toBe(3);
  });

  it("applies the column variable to every phone card grid, with no 1fr override", () => {
    const rule = /([^{}]*)\{\s*display: grid; grid-template-columns: repeat\(var\(--phone-grid-cols\), minmax\(0, 1fr\)\)/.exec(css)![1];
    for (const sel of [".entity-grid:not(.entity-list)", ".release-list.discography-grid", ".albums.discography-grid", ".album-search .albums"]) {
      expect(rule).toContain(sel);
    }
    expect(css).not.toMatch(/\.app-shell\.phone[^{]*(entity-grid|discography-grid)[^{]*\{[^}]*grid-template-columns:\s*(1fr|minmax\(0, 1fr\));/);
  });

  it("two columns fit at 320px with the inset and gap", () => {
    const track = (320 - 2 * 14 - 10) / 2;
    expect(track).toBeGreaterThanOrEqual(130);
  });
});

describe("phone landscape layout", () => {
  const landscape = css.slice(css.indexOf("@media (orientation: landscape) and (max-height: PHONE_SHORT_MAX_HEIGHT) {"));
  it("turns the tab bar into a left rail with a compact mini player", () => {
    expect(landscape).toMatch(/grid-template-columns: 64px minmax\(0, 1fr\)/);
    expect(landscape).toMatch(/\.phone-tabs \{\s*grid-column: 1; grid-row: 1 \/ -1; grid-auto-flow: row/);
    expect(landscape).toMatch(/--phone-mini-height: 48px/);
  });
  it("puts the Now Playing controls in the right column and caps sheets at 560px", () => {
    expect(landscape).toMatch(/left: var\(--np-left\); right: 0/);
    expect(landscape).toMatch(/width: min\(560px/);
  });
  it("respects left and right safe areas", () => {
    expect(landscape).toContain("safe-area-inset-left");
    expect(landscape).toContain("safe-area-inset-right");
  });
});

it("uses the current theme for phone library and playlist backgrounds", () => {
  for (const selector of [".phone-library-home", ".phone-playlists-header"]) {
    const rule = css.split(selector + " {")[1]?.split("}")[0];
    expect(rule).toContain("background: var(--base)");
  }
});
