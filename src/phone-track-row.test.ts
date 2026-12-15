// @vitest-environment node
import { describe, expect, it } from "vitest";

// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
const read = (name: string): string => readFileSync(new URL(name, import.meta.url), "utf8");
// Git can check this stylesheet out with CRLF on Windows.
const css = read("./phone-layout.css").replace(/\r\n/g, "\n");
const trackList = read("./TrackList.svelte");
const rule = (selector: string) => [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)].filter(m => m[1]!.includes(selector)).map(m => m[2]!).join("\n");

describe("phone track rows", () => {
  it("ends long titles and subtitles in a single-line ellipsis, never a mask or hard clip", () => {
    const body = rule(".track-list-viewport li .track-title strong,\n.app-shell.phone .track-list-viewport li .track-subtitle");
    expect(body).toContain("text-overflow: ellipsis");
    expect(body).toContain("white-space: nowrap");
    expect(css).not.toMatch(/mask-image:\s*linear-gradient\(90deg, #000 calc\(100% - 28px\)/);
  });
  it("keeps buffering and playing markers out of row layout over the artwork", () => {
    expect(rule(".track-list-viewport li .position-slot")).toContain("display: contents");
    const artwork = rule("li .phone-track-artwork");
    const marker = rule(".phone-track-artwork > .playback-state");
    expect(artwork).toContain("position: relative");
    expect(artwork).toContain("width: 44px; height: 44px");
    expect(marker).toContain("position: absolute");
    expect(marker).toContain("inset: auto 2px 2px auto");
    expect(marker).toContain("width: 20px; height: 20px");
    expect(marker).toContain("clip: auto");
    expect(marker).toContain("pointer-events: none");
    expect(css).not.toContain(".playback-state:not(.status-buffering)");
    expect(rule("li.current")).toContain("background");
    expect(rule("li.current")).toContain("border-radius");
  });
  it("keeps the title and its Jellyfin button in one line without blocking the action", () => {
    expect(rule(".track-list-viewport li .title-line")).toContain("display: flex");
    expect(rule(".title-line > .track-title")).toContain("width: auto");
    expect(rule("li button.jellyfin-availability")).toContain("z-index: 2");
  });
  it("lets the album give way first, with its own ellipsis, on the artist and album line", () => {
    expect(rule(".track-subtitle > .album > .album-link")).toContain("text-overflow: ellipsis");
    expect(rule(".track-subtitle > .artist-link")).toContain("max-width: 60%");
  });
  it("shows artist and album links as plain text, underlined only on hover or focus", () => {
    expect(rule(".track-list-viewport li .album-link")).toContain("text-decoration: none");
    expect(trackList).toContain("@media(hover:hover){.artist-link:hover,.album-link:hover{text-decoration:underline}}");
  });
  it("fades the right edge of scrollable tab strips", () => {
    expect(css).toMatch(/nav\.tabs,[\s\S]*mask-image: linear-gradient\(90deg, #000 calc\(100% - 36px\), transparent\)/);
  });
  it("only animates the equalizer while playing and respects reduced motion", () => {
    expect(trackList).toContain(".playback-playing-icon .eq-bar{animation:eq-bounce");
    expect(trackList).toContain(".playback-paused-icon .eq-bar:nth-child(1){transform:scaleY(.55)}");
    expect(trackList).toMatch(/prefers-reduced-motion: reduce\)\{\.playback-playing-icon \.eq-bar\{animation:none\}/);
  });
});

describe("phone header layout", () => {
  const rules = (selector: string) => [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)].filter(m => m[1]!.includes(selector)).map(m => m[2]!).join("\n");
  it("is a flex row with a reserved, non-shrinking slot for status indicators, never an overlay", () => {
    expect(rules("phone > main > header")).toContain("flex-wrap: nowrap");
    expect(rules(".header-actions")).toContain("flex: none");
    expect(css).not.toMatch(/main:has\(> \.search-panel\) > header \{[^}]*position: absolute/);
    expect(rules("main:has(> .search-panel) > header")).not.toContain("pointer-events: none");
  });
  it("hides the back arrow when there is nowhere to go back to", () => {
    expect(rules('[aria-label="Go back"]:disabled')).toContain("display: none");
  });
  it("puts Search, its icon and the Filters badge in one non-wrapping row", () => {
    expect(rules(".search-content > .search-form { flex-wrap: nowrap")).toBeDefined();
    expect(css).toContain(".phone-filters-open .phone-filters-badge { position: absolute");
  });
});

describe("phone row polish", () => {
  it("insets rows 12px, spaces the artist/album separator and keeps header icon buttons plain", () => {
    expect(rule("li[data-track-index]")).toContain("padding: 3px 4px 3px 12px");
    expect(rule(".track-subtitle { display: flex")).toBeDefined();
    expect(css).toMatch(/\.track-subtitle \{ display: flex; align-items: baseline; gap: 4px; \}/);
    expect(css).toMatch(/header \.phone-tools-open,\n\.app-shell\.phone \.track-list-viewport li \.row-actions button \{\n  background: transparent/);
  });
});

