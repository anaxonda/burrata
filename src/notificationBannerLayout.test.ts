import { describe, expect, it } from "vitest";

// jsdom has no layout engine, so this pins the CSS contract that keeps the
// failure notice message readable: the message keeps a real minimum width and
// the action buttons wrap below it (checked visually with headless Chromium in
// .cache/toast during development).
// @ts-expect-error Node built-in; the frontend tsconfig has no Node types.
import { readFileSync } from "node:fs";
const css: string = readFileSync(new URL("./style.css", import.meta.url), "utf8");
const phoneCss: string = readFileSync(new URL("./phone-layout.css", import.meta.url), "utf8");

function rule(source: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const matches = [...source.matchAll(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`, "g"))];
  expect(matches.length, `rule ${selector}`).toBeGreaterThan(0);
  return matches.map(match => match[1]).join("\n");
}

describe("notification banner layout", () => {
  it("lets banners wrap and gives the message a minimum column", () => {
    expect(rule(css, ".notification-stack .banner")).toMatch(/flex-wrap:\s*wrap/);
    const message = rule(css, ".notification-stack .banner > span");
    expect(message).toMatch(/flex:\s*1 1 12rem/);
    expect(message).toMatch(/min-width:\s*min\(12rem,\s*100%\)/);
  });

  it("stacks the playback failure message above its wrapping actions", () => {
    expect(rule(css, ".notification-stack .player-error")).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)\s*;/);
    expect(rule(css, ".player-error-actions")).toMatch(/flex-wrap:\s*wrap/);
    expect(phoneCss).toMatch(/\.player-error-actions\s*\{\s*flex-wrap:\s*wrap/);
  });
});
