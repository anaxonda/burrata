// @vitest-environment node
import { describe, expect, it } from "vitest";

// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
const read = (name: string): string => readFileSync(new URL(name, import.meta.url), "utf8");
const css = read("./phone-layout.css");
const trackList = read("./TrackList.svelte");
const rule = (selector: string) => [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)].filter(m => m[1]!.includes(selector)).map(m => m[2]!).join("\n");

describe("phone track rows", () => {
  it("ends long titles and subtitles in a single-line ellipsis, never a mask or hard clip", () => {
    const body = rule(".track-list-viewport li .track-title strong,\n.app-shell.phone .track-list-viewport li .track-subtitle");
    expect(body).toContain("text-overflow: ellipsis");
    expect(body).toContain("white-space: nowrap");
    expect(css).not.toMatch(/mask-image:\s*linear-gradient\(90deg, #000 calc\(100% - 28px\)/);
  });
  it("has no left gutter and draws the playing marker on the artwork inside the row", () => {
    expect(rule(".track-list-viewport li .position-slot")).toContain("display: none");
    const marker = rule(".track-list-viewport li .playback-state:not(.status-buffering)");
    expect(marker).toContain("position: absolute");
    expect(rule("li.current")).toContain("background");
    expect(rule("li[data-track-index]")).toContain("border-radius");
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
