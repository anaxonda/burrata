// @ts-expect-error Node built-ins are available to Vitest, not to the app's types.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source: string = readFileSync("src/LibrarySidebar.svelte", "utf8");
const markSource: string = readFileSync("src/BrandMark.svelte", "utf8");
const px = (rule: RegExp, css = source) => Number(rule.exec(css)![1]);

describe("sidebar header", () => {
  it("shares the default mark and preset vector at compact and regular sizes", () => {
    expect(source).toContain("<BrandMark />");
    expect(px(/\.compact \.library-brand \{ --brand-mark-size: (\d+)px/)).toBe(26);
    expect(markSource).toContain('import burrataLogo from "./assets/branding/burrata.png"');
    expect(markSource).toContain('viewBox="0 0 32 32"');
    expect(markSource).toContain('[data-print-palette], [data-theme]');
    expect(markSource).toContain('aria-hidden="true"');
  });
  it("leaves room for the whole name at the default 200px width", () => {
    const padding = px(/\.library-sidebar \{[^}]*padding: 22px (\d+)px/);
    const bleed = px(/\.library-topbar \{[^}]*margin:0 -(\d+)px/);
    const gap = px(/\.library-topbar \{[^}]*gap:(\d+)px/);
    const brandGap = px(/\.library-brand \{[^}]*gap: (\d+)px/);
    const mark = px(/\.brand-mark \{[^}]*width: var\(--brand-mark-size, (\d+)px\)/, markSource);
    const settings = px(/\.header-settings \{[^}]*width:(\d+)px/);
    const toggle = px(/\n {2}\.rail-toggle \{[^}]*width:(\d+)px/);
    // "burrata" measures 72px at the header's 20px/760 type in Chromium; keep a few pixels spare.
    const room = 200 - 1 - 2 * padding + 2 * bleed - 2 * gap - settings - toggle - mark - brandGap;
    expect(room).toBeGreaterThanOrEqual(78);
  });
});
