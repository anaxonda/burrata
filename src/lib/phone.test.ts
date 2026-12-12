import { describe, expect, it } from "vitest";
import { PHONE_QUERY } from "./phone.svelte";

describe("phone layout query", () => {
  it("covers narrow windows and short touch screens", () => {
    expect(PHONE_QUERY).toContain("(max-width: 699px)");
    expect(PHONE_QUERY).toMatch(/\(pointer: coarse\) and \(max-height: 500px\)/);
  });
});
