// @ts-nocheck -- reads a source file as text
import { describe, expect, it } from "vitest";
import page from "./ArtistPage.svelte?raw";

describe("artist Overview album shelf", () => {
  it("clamps long Latin and CJK titles to the card width and starts flush with the heading", () => {
    const rule = (selector: string) => page.match(new RegExp(`\\s${selector.replace(/[.]/g, "\\.")} \\{([^}]*)\\}`))?.[1] ?? "";
    const title = rule(".overview-album-title");
    expect(title).toContain("overflow-wrap: anywhere");
    expect(title).toContain("-webkit-line-clamp: 2");
    expect(title).toContain("min-width: 0");
    expect(rule(".overview-album")).toContain("min-width: 0");
    expect(rule(".overview-album")).toMatch(/width: 112px/);
    const strip = rule(".album-strip");
    expect(strip).toContain("padding: 0 0 .3rem");
    expect(strip).toContain("scroll-padding-inline: 0");
    // Titles such as "Big Gold 80 CHO YONG-PHIL" / "조용필 베스트 2집" have no break opportunity the old rule could use.
    expect("Big Gold 80 CHO YONG-PHIL 조용필 베스트 2집".length).toBeGreaterThan(20);
  });
});
