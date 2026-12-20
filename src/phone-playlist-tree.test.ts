// @ts-nocheck -- reads source files as text
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/phone-layout.css", "utf8");

describe("phone Playlists page tree", () => {
  it("shows folder and group names exactly as stored and indents nested folders", () => {
    const summary = css.match(/\.app-shell\.phone \.phone-source-group > summary \{([^}]*)\}/)?.[1] ?? "";
    expect(summary).not.toContain("text-transform");
    expect(css).toMatch(/\.phone-source-group \.phone-source-group \{[^}]*margin-inline-start: 14px/);
  });
});
