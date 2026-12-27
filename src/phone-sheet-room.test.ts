// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
const read = (name: string): string => readFileSync(`src/${name}`, "utf8");

describe("room for text and actions on small screens", () => {
  it("caps the heading of every sheet, so long credits under a short title leave room for the actions", () => {
    expect(read("PhoneSheet.svelte")).toMatch(/h2 \{[^}]*max-height: 40dvh; overflow: auto;/);
  });
  it("gives sheets on the party guest page, which stands without the app shell, the same rules", () => {
    const rules = [read("phone-layout.css"), read("PhoneSheet.svelte")].join("\n").split("\n").filter(line => line.includes(".phone-actions") && /\.phone \.phone-actions/.test(line));
    expect(rules.length).toBeGreaterThan(10);
    expect(rules.filter(line => !line.includes(":is(.app-shell, .party-guest).phone .phone-actions"))).toEqual([]);
    expect(read("PartyGuest.svelte")).toContain('<main class="party-guest" class:phone={isPhone()}');
  });
  it("says the count of a library artist once and saves height, on small phones only", () => {
    expect(read("LibraryBrowser.svelte")).toContain('<small class="loaded-count">');
    const css = read("phone-layout.css").split("\n").filter(line => line.includes("loaded-count") || line.includes(".entity-header"));
    expect(css).toHaveLength(4);
    expect(css.every(line => line.startsWith(".app-shell.phone.phone-small "))).toBe(true);
    expect(css.find(line => line.includes("loaded-count"))).toContain("display: none");
  });
  it("lets the label of a sheet row wrap", () => {
    expect(read("PhoneSheet.svelte")).toMatch(/\.sheet-row > span:not\(\.sheet-chevron\)\) \{ min-width: 0; white-space: normal;/);
  });
  it("hides this device's playback error only while the party screen shows a song", () => {
    expect(read("PartyLayer.svelte")).toContain('.app-shell:has([data-testid="party-now"]) .notification-stack .player-error) { display: none; }');
  });
  it("ends Up next above the seek bar on a phone on its side", () => {
    expect(read("PartyLayer.svelte")).toMatch(/\[data-phone-landscape="true"\]:not\(\.standalone\) \.pl-next \{ top: [^;]+; bottom: calc\(128px/);
  });
  it("puts a failed song's message over the cover on short portrait screens too: the title and the seek bar stay readable", () => {
    const css = read("phone-layout.css");
    expect(css).toContain(".app-shell.phone .notification-stack.fullscreen { inset-block-start: calc(var(--sai-top) + 48px);");
    expect(css).not.toContain("(orientation: portrait) and (max-height: 480px)");
  });
});
