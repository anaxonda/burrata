import { describe, expect, it } from "vitest";
import { SPIN_MULTIPLIERS, parseSpinMultiplier, stepSpinMultiplier, spinSecondsWith, spinRpm, RECORD_RPM, spinMultiplierKey } from "./np-appearance";
describe("record spin multiplier", () => {
  it("steps through the table and stops at the ends", () => {
    expect(stepSpinMultiplier(1, 1)).toBe(1.25); expect(stepSpinMultiplier(1, -1)).toBe(0.8);
    expect(stepSpinMultiplier(2, 1)).toBe(2); expect(stepSpinMultiplier(0.5, -1)).toBe(0.5);
    expect(SPIN_MULTIPLIERS.includes(1)).toBe(true);
  });
  it("clamps and snaps stored values, defaulting to 1", () => {
    expect(parseSpinMultiplier(null)).toBe(1); expect(parseSpinMultiplier("junk")).toBe(1); expect(parseSpinMultiplier("100")).toBe(2); expect(parseSpinMultiplier("0.01")).toBe(0.5); expect(parseSpinMultiplier("1.26")).toBe(1.25);
  });
  it("persists through a storage round trip", () => {
    const store = new Map<string, string>(); store.set(spinMultiplierKey, String(stepSpinMultiplier(1, 1)));
    expect(parseSpinMultiplier(store.get(spinMultiplierKey))).toBe(1.25);
  });
  it("rotation speed = mode speed × multiplier", () => {
    expect(60 / spinSecondsWith(spinRpm("record", null), 1)).toBeCloseTo(RECORD_RPM);
    expect(60 / spinSecondsWith(spinRpm("bar", { bpm: 120 }), 2)).toBeCloseTo(60);
    expect(60 / spinSecondsWith(spinRpm("beat", { bpm: 120 }), 0.5)).toBeCloseTo(60);
  });
});
import { parseSpinSpeed } from "./np-appearance";
describe("still record", () => {
  it("parses, keeps old values and never turns", () => {
    expect(parseSpinSpeed("still")).toBe("still"); expect(parseSpinSpeed("bar")).toBe("bar"); expect(parseSpinSpeed("record")).toBe("record"); expect(parseSpinSpeed("junk")).toBe("record");
    expect(spinRpm("still", { bpm: 120 })).toBe(0);
    expect(spinSecondsWith(spinRpm("still", null), 2)).toBe(Infinity);
  });
});
it("knows the two-bar turn and still falls back safely for unknown choices", () => {
  expect(parseSpinSpeed("bars2")).toBe("bars2");
  expect(spinRpm("bars2", { bpm: 120 })).toBe(15);
  expect(parseSpinSpeed("bars8")).toBe("record");
});
