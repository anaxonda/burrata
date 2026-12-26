// @ts-nocheck -- reads a source file from disk; the node types are not part of the app tsconfig
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import css from "./ShareIndicator.svelte?raw";
import app from "./App.svelte?raw";
const phoneLayout = readFileSync("src/phone-layout.css", "utf8");

describe("sharing indicator in the desktop playback bar", () => {
  it("is taken out of the footer grid so no grid placement can hide it, at the far left, in every state", () => {
    expect(css).toMatch(/:global\(footer\.player > \.share-indicator-button\) \{[^}]*position: absolute;[^}]*left: 12px/);
    // It is placed beside the cover art (and the text moves over by its width) instead of padding the whole bar.
    expect(css).toContain("--share-w");
    expect(css).not.toMatch(/footer\.player\.has-share-indicator\) \{ padding-left/);
    // No rule hides the button when sharing is off on desktop (it is only faint).
    expect(css).not.toMatch(/share-indicator-button[^{]*\{[^}]*display:\s*none/);
  });

  it("in Now Playing it sits in the free middle of the time row, not beside the device chip or the transport", () => {
    const indicator = readFileSync(process.cwd() + "/src/ShareIndicator.svelte", "utf8");
    expect(indicator).toContain('footer.querySelector<HTMLElement>(".player-scrubber")');
    expect(indicator).not.toContain('".device-chip, .player-transport"');
  });

  it("shows mobile sharing as a small inline marker beside the cover, positioned by the indicator, with no taller row", () => {
    expect(app).toMatch(/<div class="now-playing"[^>]*>[\s\S]*?\{#if phone\}\{@render playbackShareIndicator\(\)\}\{\/if\}/);
    expect(css).toContain('classList.contains("now-playing")');
    expect(phoneLayout).toMatch(/footer\.player \.share-indicator-button \{[^}]*position: absolute;[^}]*min-height: 0; height: 16px;[^}]*border: 0/);
    expect(phoneLayout).not.toMatch(/share-indicator-button \{[^}]*min-height: 44px/);
  });

  it("keeps compact sidebar controls large enough to tap", () => {
    expect(phoneLayout).toContain(".sidebar-tools input { min-height: 48px; }");
    expect(phoneLayout).toContain(".collapse-sidebar { min-width: 48px; min-height: 48px; }");
  });

  it("paints the top edge of the phone Playlists and drawer filters across their scrollers", () => {
    expect(phoneLayout).toMatch(/\.phone-playlists-header \{[^}]*margin-inline: -12px;[^}]*background: var\(--base\);/);
    expect(phoneLayout).toMatch(/\.library-sidebar \.sidebar-tools \{[^}]*margin-inline: -14px;[^}]*padding: var\(--sai-top\)/);
  });

  it("the footer carries the classes that reserve its space", () => {
    expect(app).toContain("class:has-share-indicator=");
    expect(app).toContain('class:share-party={sharing === "party"}');
  });

  it("in phone Now Playing the marker is an inline flex item beside the heart, never absolutely placed on its own line", () => {
    // relative, not static: a static marker lets its ::after hit area cover every control of the player.
    expect(phoneLayout).toMatch(/\.app-shell\.phone\.phone-np > footer\.player > \.now-playing > \.share-indicator-button \{[^}]*position: relative !important;[^}]*top: auto !important/);
  });
});
