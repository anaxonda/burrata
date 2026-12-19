// @ts-expect-error node builtin without node types
import { readFileSync } from "node:fs";

declare const process: { cwd(): string };
const css: string = readFileSync(`${process.cwd()}/src/style.css`, "utf8");
import { expect, it } from "vitest";


it("resets native iOS button and text-input appearance in the base layer", () => {
  expect(css).toMatch(/button,\s*input:where\(:not\([^)]*\[type="range"\][^)]*\)\),\s*textarea\s*{\s*-webkit-appearance: none;\s*appearance: none;/);
});

it("styles WebKit range tracks and thumbs only on iOS, leaving the waveform slider alone", () => {
  const block = css.slice(css.indexOf("@supports (-webkit-touch-callout: none)"));
  expect(block).toContain("::-webkit-slider-runnable-track");
  expect(block).toContain("::-webkit-slider-thumb");
  expect(block).toContain(":not(.waveform-range, .waveform-disabled-range)");
});
