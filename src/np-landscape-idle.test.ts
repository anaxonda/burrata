// @vitest-environment node
// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./phone-layout.css", import.meta.url), "utf8");
const block = css.slice(css.indexOf("Short-and-wide Now Playing, controls hidden"));
const rules = block.slice(0, block.indexOf("/* Portrait Now Playing"));

describe("landscape phone Now Playing with hidden controls", () => {
  it("keeps the artwork in place (no portrait idle shift) inside the short-landscape query", () => {
    expect(rules).toContain("@media (orientation: landscape) and (max-height: PHONE_SHORT_MAX_HEIGHT)");
    expect(rules).toMatch(/\.np-idle:not\(\.np-gridbar\) \.now-playing-view:where\(:not\(\.embedded\)\):not\(\.side-by-side\) \.artwork-stage \{ transform: none; \}/);
  });
  it("moves the slim title and seek line to the right column, right of the artwork column", () => {
    expect(rules).toMatch(/\.np-slim-keep \{ left: calc\(var\(--np-left\) \+ 8px\);/);
    expect(rules).toContain("transform: translateY(-50%)");
  });
});
