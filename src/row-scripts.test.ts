// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

it("names row-sized Arabic fonts before the system's own pick, after every Latin face", () => {
  const stack = /:root \{[^}]*?font-family:([^;]*);/.exec(readFileSync(new URL("./style.css", import.meta.url), "utf8"))![1]!
    .replace(/\/\*[\s\S]*?\*\//g, "").split(",").map(name => name.trim().replaceAll('"', ""));
  expect(stack.indexOf("Noto Sans Arabic")).toBeGreaterThan(stack.indexOf("Segoe UI"));
  expect(stack.indexOf("Noto Naskh Arabic")).toBeLessThan(stack.indexOf("sans-serif"));
});
