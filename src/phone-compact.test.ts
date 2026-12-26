// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./phone-layout.css", import.meta.url), "utf8");
const pageScroll = readFileSync(new URL("./page-scroll.css", import.meta.url), "utf8");

describe("small phone bars", () => {
  it("lowers the tab bar and mini player in portrait only", () => {
    expect(css).toContain(".app-shell.phone.phone-small:not(.phone-landscape):not(.phone-np) { --phone-bar-height: 44px; --phone-mini-height: 46px; }");
    expect(css).toContain("--phone-tabs-height: calc(var(--phone-bar-height) + var(--sai-bottom));");
    expect(pageScroll).toContain("--page-bottom: calc(44px + var(--sai-bottom) + 46px);");
  });

  it("moves everything that slides with the bar by its height, not a fixed 56px", () => {
    expect(css).toContain("--tabs-shift: var(--phone-bar-height);");
    expect(css).toContain("margin-bottom: calc(-1 * var(--phone-bar-height));");
    expect(css).toContain("margin-bottom: calc(var(--offline-height) - var(--phone-bar-height));");
  });
});
