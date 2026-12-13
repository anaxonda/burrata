import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./player.css", import.meta.url), "utf8");
const app = readFileSync(new URL("./App.svelte", import.meta.url), "utf8");

describe("sharing indicator in the desktop playback bar", () => {
  it("is taken out of the footer grid so no grid placement can hide it, at the far left, in every state", () => {
    expect(css).toMatch(/\.app-shell:not\(\.phone\) footer\.player > \.share-indicator-button \{[^}]*position: absolute;[^}]*left: 12px/);
    expect(css).toMatch(/footer\.player\.has-share-indicator \{ padding-left: 52px/);
    expect(css).toMatch(/has-share-indicator\.share-party \{ padding-left: 104px/);
    // No rule hides the button when sharing is off on desktop (it is only faint).
    expect(css).not.toMatch(/share-indicator-button[^{]*\{[^}]*display:\s*none/);
  });

  it("the footer carries the classes that reserve its space", () => {
    expect(app).toContain("class:has-share-indicator=");
    expect(app).toContain('class:share-party={sharing === "party"}');
  });
});
