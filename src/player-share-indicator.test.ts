import { describe, expect, it } from "vitest";

import css from "./ShareIndicator.svelte?raw";
import app from "./App.svelte?raw";

describe("sharing indicator in the desktop playback bar", () => {
  it("is taken out of the footer grid so no grid placement can hide it, at the far left, in every state", () => {
    expect(css).toMatch(/:global\(footer\.player > \.share-indicator-button\) \{[^}]*position: absolute;[^}]*left: 12px/);
    // It is placed beside the cover art (and the text moves over by its width) instead of padding the whole bar.
    expect(css).toContain("--share-w");
    expect(css).not.toMatch(/footer\.player\.has-share-indicator\) \{ padding-left/);
    // No rule hides the button when sharing is off on desktop (it is only faint).
    expect(css).not.toMatch(/share-indicator-button[^{]*\{[^}]*display:\s*none/);
  });

  it("the footer carries the classes that reserve its space", () => {
    expect(app).toContain("class:has-share-indicator=");
    expect(app).toContain('class:share-party={sharing === "party"}');
  });
});
