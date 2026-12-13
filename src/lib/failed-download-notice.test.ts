import { describe, expect, it } from "vitest";
import { failedBadgeCount, loadSeenFailures, saveSeenFailures, unseenFailures } from "./failed-download-notice";

function memory() {
  const data = new Map<string, string>();
  return { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => void data.set(k, v) };
}

describe("failed download notice", () => {
  it("announces only failures that were not seen", () => {
    expect(unseenFailures(["a", "b"], new Set(["a"]))).toEqual(["b"]);
  });
  it("remembers seen failures across reloads so they never reappear", () => {
    const store = memory();
    saveSeenFailures(new Set(["a", "b"]), store);
    expect(unseenFailures(["a", "b"], loadSeenFailures(store))).toEqual([]);
    expect(unseenFailures(["a", "b", "c"], loadSeenFailures(store))).toEqual(["c"]);
  });
  it("keeps a badge count while failures remain, seen or not", () => {
    expect(failedBadgeCount(["a", "b"])).toBe(2);
    expect(failedBadgeCount([])).toBe(0);
  });
  it("tolerates corrupt storage", () => {
    expect(loadSeenFailures({ getItem: () => "{not json" }).size).toBe(0);
  });
});
