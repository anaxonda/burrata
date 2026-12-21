// @vitest-environment node
// @ts-expect-error The app's TypeScript config carries no Node types; vitest runs this file in Node.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./style.css", import.meta.url), "utf8");

describe("safe-area variables", () => {
  it("falls back from env() to the native Android inset variable, defaulting to 0px", () => {
    for (const side of ["top", "right", "bottom", "left"]) {
      expect(css).toContain(
        `--sai-${side}: max(env(safe-area-inset-${side}, 0px), var(--android-inset-${side}, 0px));`,
      );
    }
  });
});
