// @ts-expect-error Node built-ins are available to Vitest, not to the app's types.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

describe("iOS focus zoom", () => {
  it("gives fields 16px text on iOS only, and leaves pinch zoom alone", () => {
    const rule = /@supports \(-webkit-touch-callout: none\) \{\s*html \{ touch-action: manipulation; \}[^}]*font-size: max\(16px, 1rem\) !important;/;
    expect(read("./style.css")).toMatch(rule);
    expect(read("../index.html")).not.toMatch(/user-scalable|maximum-scale/);
  });

  it("leaves no field out, except the pairing code which is larger still", () => {
    const selector = /html :is\(input:not\(([^)]*)\), select, textarea, \[contenteditable\]/.exec(read("./style.css"));
    expect(selector?.[1].split(",").map(part => part.trim())).toEqual([
      '[type="checkbox"]', '[type="radio"]', '[type="range"]', '[type="color"]', '[type="file"]', ".pair-code-field input",
    ]);
    expect(read("./PairCodeField.svelte")).toContain(".pair-code-field input { font-size: 1.4rem;");
  });
});
