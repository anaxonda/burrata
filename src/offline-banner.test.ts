// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const app = read("./App.svelte"), style = read("./style.css"), phone = read("./phone-layout.css");

describe("server not reachable strip", () => {
  it("lives inside the shell, which marks itself so pages can keep its room free", () => {
    const shell = app.indexOf('class="app-shell" inert');
    expect(shell).toBeGreaterThan(0);
    expect(app.indexOf('class="server-offline-notice"')).toBeGreaterThan(shell);
    expect(app).toContain("class:server-offline={serverUnreachable}");
  });

  it("sits above the player and the phone tab bar, never over a page header", () => {
    const rule = /\.server-offline-notice \{[^}]*\}/.exec(style)![0];
    expect(rule).toContain("bottom: var(--player-height, 84px)");
    expect(rule).not.toMatch(/(^|[\s;{])top:/);
    expect(style).toMatch(/\.app-shell\.server-offline > :is\(main,[^}]*margin-bottom: var\(--offline-height\)/);
    expect(phone).toContain("bottom: calc(var(--phone-tabs-height) + var(--player-height, var(--phone-mini-height)));");
    expect(phone).toContain("padding-bottom: calc(var(--page-bottom) + var(--offline-height));");
  });
});
