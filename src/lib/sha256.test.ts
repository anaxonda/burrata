// @ts-expect-error The app's TypeScript config carries no Node types; this runs in Node.
import { createHash } from "node:crypto";
import { expect, it } from "vitest";
import { sha256Hex } from "./sha256";

it("matches the standard SHA-256, across block lengths and non-ASCII text", () => {
  for (const text of ["", "abc", "björk\njóga", "x".repeat(55), "x".repeat(56), "x".repeat(64), "y".repeat(1000)]) {
    expect(sha256Hex(text), `${text.length}`).toBe(createHash("sha256").update(text).digest("hex"));
  }
});
