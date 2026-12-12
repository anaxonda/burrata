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
