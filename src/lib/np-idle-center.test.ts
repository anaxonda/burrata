import { describe, expect, it } from "vitest";
import { idleGroupLayout, IDLE_GROUP_GAP } from "./np-idle-center";

describe("idle cover group", () => {
  const phone = { coverTop: 72, coverHeight: 320, viewportHeight: 760, safeTop: 24, safeBottom: 0 };
  it("centres cover, gap and title block between the safe areas", () => {
    const { shift, slimTop } = idleGroupLayout({ ...phone, slimHeight: 40 });
    const top = phone.coverTop + shift, bottom = slimTop + 40;
    expect(Math.abs((top - phone.safeTop) - (phone.viewportHeight - bottom))).toBeLessThanOrEqual(1);
    expect(slimTop).toBe(top + phone.coverHeight + IDLE_GROUP_GAP);
  });
  it("centres the cover alone when nothing else stays", () => {
    const { shift } = idleGroupLayout({ ...phone, slimHeight: 0 });
    expect(phone.coverTop + shift).toBe(24 + (760 - 24 - 320) / 2);
  });
  it("never pushes the cover above the safe area", () => {
    expect(idleGroupLayout({ ...phone, coverHeight: 900, slimHeight: 40 }).shift).toBe(phone.safeTop - phone.coverTop);
  });
});
