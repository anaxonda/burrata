import { expect, it } from "vitest";
import { BACKDROP_SIGMA, backdropPixels, blurPixels, toneAdjust } from "./soft-backdrop";

it("keeps cover data intact and neutralizes both Monochrome backgrounds, including partial transparency", () => {
  const source = new Uint8ClampedArray([255, 60, 40, 255, 0, 100, 184, 72, 200, 80, 30, 255, 110, 40, 0, 0]);
  const original = source.slice();
  const neutral = backdropPixels(source, 2, 2, true);
  const colour = backdropPixels(source, 2, 2, false);
  const blurred = blurPixels(original, 2, 2, BACKDROP_SIGMA);
  expect(colour.dark).toEqual(toneAdjust(blurred, 1.2, 1));
  expect(colour.light).toEqual(toneAdjust(blurred, 1.05, 1.12));
  for (const layer of [neutral.dark, neutral.light]) {
    for (let i = 0; i < layer.length; i += 4) {
      expect(layer[i]).toBe(layer[i + 1]);
      expect(layer[i]).toBe(layer[i + 2]);
      expect(layer[i + 3]).toBe(blurred[i + 3]);
    }
  }
  expect(neutral.dark).not.toEqual(colour.dark);
  expect(neutral.light).not.toEqual(neutral.dark);
  expect(source).toEqual(original);
});
