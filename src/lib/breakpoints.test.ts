// @ts-nocheck -- reads stylesheets from disk; the node types are not part of the app tsconfig
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DESKTOP_MIN_WIDTH, expandBreakpointTokens, PHONE_MAX_WIDTH } from "./breakpoints";
import { PHONE_QUERY, PHONE_MAX_WIDTH as FROM_PHONE } from "./phone.svelte";

describe("one phone breakpoint", () => {
  it("is shared by the TypeScript query and the CSS tokens", () => {
    expect(FROM_PHONE).toBe(PHONE_MAX_WIDTH);
    expect(PHONE_QUERY).toContain(`max-width: ${PHONE_MAX_WIDTH}px`);
    expect(expandBreakpointTokens("(max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT)")).toBe(PHONE_QUERY);
  });
  it("leaves no width between the phone and desktop layouts", () => {
    expect(DESKTOP_MIN_WIDTH).toBe(PHONE_MAX_WIDTH + 1);
  });
  it("is not respelled as a number in any stylesheet media query", () => {
    const dir = join(__dirname, "..");
    // ActionMenu.svelte is being reworked in a parallel branch; convert it there.
    const files = readdirSync(dir).filter(name => /\.(css|svelte)$/.test(name) && name !== "ActionMenu.svelte");
    const offenders: string[] = [];
    for (const name of files) {
      readFileSync(join(dir, name), "utf8").split("\n").forEach((line, index) => {
        if (/@media[^{]*\((max-width|min-width):\s*(699|700|701)px\)/.test(line) || /@media[^{]*orientation: landscape[^{]*max-height:\s*500px/.test(line)) offenders.push(`${name}:${index + 1}`);
      });
    }
    expect(offenders).toEqual([]);
  });
});
