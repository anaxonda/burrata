import { expect, it } from "vitest";
import { insecureDownloadHint } from "./web-device.svelte";
it("hints about the browser's insecure-download warning only on plain http", () => {
  expect(insecureDownloadHint("http:")).toBe("Your browser may warn because this local link isn't https; choose Keep.");
  expect(insecureDownloadHint("https:")).toBe("");
});
