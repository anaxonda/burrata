import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const css = readFileSync(new URL("./phone-layout.css", import.meta.url), "utf8");

it("gives checkbox, radio and help-link rows in phone Settings a 40px target", () => {
  expect(css).toContain('.app-shell.phone .settings label:has(> input:is([type="checkbox"], [type="radio"])) { min-height: 40px; align-content: center; }');
  expect(css).toContain(".app-shell.phone .settings .tool-links a { display: inline-flex; align-items: center; min-height: 40px; }");
});
