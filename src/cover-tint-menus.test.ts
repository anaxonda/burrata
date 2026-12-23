// @ts-expect-error Node built-ins are available to Vitest, not to the app's types.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

describe("menus over the cover-tinted player panel", () => {
  it("get an opaque surface back wherever the panel makes it transparent", () => {
    const css: string = readFileSync("src/np-layout.css", "utf8");
    expect(css).toContain(".player-panel-host { --surface: transparent;");
    expect(css).toContain("--solid-surface: var(--surface)");
    expect(css).toMatch(/\.player-panel-host :is\(dialog, \[popover\][^)]*\) \{ --surface: var\(--solid-surface\)/);
  });
});
