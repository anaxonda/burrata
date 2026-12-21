// @ts-expect-error node types are not in the frontend tsconfig; the test reads source files as text.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

// `?raw` CSS imports come back empty under the test config; read the file directly like the other CSS tests.
const css = readFileSync(new URL("./player.css", import.meta.url), "utf8");

it("the short-window compact override leaves live radio's own layout and status alone", () => {
  const start = css.indexOf("@media (max-height: 760px) and (min-width: 900px)");
  const block = css.slice(start, css.indexOf("\n}\n", start));
  const rules = block.split("\n").filter((line: string) => line.includes('footer.player[data-tier="wide"]'));
  expect(rules.length).toBeGreaterThan(0);
  for (const rule of rules) expect(rule).toContain(":not(.radio-live)");
});
