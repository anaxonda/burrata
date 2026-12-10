import { expect, it } from "vitest";
import { editionDiscoveryControl } from "./edition-discovery";

it("offers Choose edition until editions are loaded", () => {
  expect(editionDiscoveryControl(false, false, 0)).toBe("choose");
});
it("hides the control when editions dedupe to one", () => {
  expect(editionDiscoveryControl(true, false, 1)).toBe("none");
  expect(editionDiscoveryControl(true, false, 0)).toBe("none");
});
it("keeps More editions while pages remain, even with one edition so far", () => {
  expect(editionDiscoveryControl(true, true, 1)).toBe("more");
});
it("reports completion only with more than one distinct edition", () => {
  expect(editionDiscoveryControl(true, false, 3)).toBe("done");
});
