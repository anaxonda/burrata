// @ts-nocheck -- reads source files from disk; the node types are not part of the app tsconfig
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/phone-layout.css", "utf8").replaceAll("\r\n", "\n");
const start = css.indexOf("/* Small phones held upright, cover view");
const block = css.slice(start, css.indexOf("\n}\n", start));
const small = ".app-shell.phone.phone-small.phone-np";

describe("large cover in Now Playing on a small phone", () => {
  it("applies to small phones held upright only, whatever their window height", () => {
    expect(start).toBeGreaterThan(0);
    expect(block).toContain("@media not ((orientation: landscape) and (max-height: PHONE_SHORT_MAX_HEIGHT)) {");
    const rules = block.split("\n").filter(line => /^ {2}\./.test(line));
    expect(rules.length).toBeGreaterThan(10);
    expect(rules.filter(line => !line.startsWith(`  ${small}`))).toEqual([]);
  });
  it("sizes the cover from the room above the controls, less the playlist line", () => {
    expect(block).toMatch(/--np-shown: max\(120px, min\(100vw - 24px, 100dvh - 192px - var\(--np-play\) - var\(--np-extra, 0px\) - var\(--sai-top\) - var\(--sai-bottom\)\)\);/);
    expect(block).toContain(`${small}:has(.np-origin) { --np-extra: 34px; }`);
  });
  it("keeps the controls in place while they fade, whatever the size of the cover", () => {
    expect(block).toMatch(/> footer\.player \{\s*top: calc\(var\(--sai-top\) \+ 8px \+ var\(--np-shown\)\);/);
  });
  it("has the times beside the seek bar by the same rules as an open panel", () => {
    expect(css).toContain(".phone-np:is(.np-expanded, .phone-small) > footer.player .player-scrubber { grid-template-columns: 40px minmax(0, 1fr) 40px;");
  });
  it("makes the close button readable on any cover", () => {
    expect(block).toMatch(/\.phone-np-handle svg \{[^}]*background: rgba\(8, 8, 12, \.6\);[^}]*color: #fff;/);
  });
});
