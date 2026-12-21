import css from "./player.css?raw";
import { expect, it } from "vitest";

it("the short-window compact override leaves live radio's own layout and status alone", () => {
  const start = css.indexOf("@media (max-height: 760px) and (min-width: 900px)");
  const block = css.slice(start, css.indexOf("\n}\n", start));
  const rules = block.split("\n").filter((line: string) => line.includes('footer.player[data-tier="wide"]'));
  expect(rules.length).toBeGreaterThan(0);
  for (const rule of rules) expect(rule).toContain(":not(.radio-live)");
});
