// @ts-nocheck -- reads source files from disk; the node types are not part of the app tsconfig
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/phone-layout.css", "utf8");
const app = readFileSync("src/App.svelte", "utf8");

describe("phone Now Playing controls", () => {
  it("does not let the sheet's large checkboxes distort switches", () => {
    expect(css).toContain('.phone-actions.phone-sheet input[type="checkbox"]:not(.setting-switch) {');
    expect(css).not.toContain('.phone-actions.phone-sheet input[type="checkbox"] {');
  });
  it("moves the cover only after the labels have faded, and back before they return", () => {
    expect(css).toContain("transform: translateY(var(--np-idle-shift, 0px)); transition: transform .4s ease .25s;");
    expect(css).toContain("transition: opacity .25s ease .22s, transform .25s ease .22s;");
    expect(css).toMatch(/prefers-reduced-motion: reduce\) \{\s+\.app-shell\.phone\.phone-np:not\(\.np-gridbar\) \.now-playing-view:where\(:not\(\.embedded\)\) \.artwork-stage,[^}]*transition: none !important/);
  });
  it("hides the phone bar even when a tapped button kept focus, and keeps the radio title line", () => {
    expect(app).toContain(":global(.app-shell.np-idle.phone) footer.player,");
    expect(app).toContain("(phone || npLoading || !liveRadioPlayback && playerDuration > 0)");
  });
});
