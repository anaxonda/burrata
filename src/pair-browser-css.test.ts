// @ts-expect-error Node built-ins are available to Vitest, not to the app's types.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source: string = readFileSync("src/PairBrowser.svelte", "utf8");

describe("pairing screen layout", () => {
  it("lets its column and fields shrink to a narrow phone", () => {
    expect(source).toMatch(/\.pair-browser \{[^}]*grid-template-columns: minmax\(0, 1fr\)/);
    expect(source).toMatch(/\n {2}input \{[^}]*min-width: 0; max-width: 100%/);
  });
});
