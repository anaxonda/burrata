import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it, vi } from "vitest";
import { activeSyncedLine, canControlParty, cleanSyncedLines, keepScreenAwake, partyIsEmpty, plainLink, progressFraction, remainingText, screenLayout } from "./party-screen";

describe("party screen helpers", () => {
  it("picks the layout from the screen size and orientation", () => {
    expect(screenLayout(1920, 1080)).toBe("wide");
    expect(screenLayout(1280, 800)).toBe("wide");
    expect(screenLayout(800, 1280)).toBe("stacked");
    expect(screenLayout(412, 915)).toBe("phone");
    expect(screenLayout(915, 412)).toBe("phone");
  });
  it("finds the sung line and ignores malformed ones", () => {
    const lines = cleanSyncedLines([{ timeSeconds: 10, text: "b" }, { timeSeconds: 2, text: "a" }, { timeSeconds: -1, text: "x" }, { timeSeconds: 5, text: " " }, null]);
    expect(lines.map((l) => l.text)).toEqual(["a", "b"]);
    expect(activeSyncedLine(lines, 1)).toBe(-1);
    expect(activeSyncedLine(lines, 2)).toBe(0);
    expect(activeSyncedLine(lines, 99)).toBe(1);
  });
  it("formats remaining time and progress", () => {
    expect(remainingText(60, 247)).toBe("-3:07");
    expect(remainingText(300, 247)).toBe("-0:00");
    expect(remainingText(1, undefined)).toBe("");
    expect(progressFraction(50, 200)).toBe(0.25);
    expect(progressFraction(5, 0)).toBe(0);
  });
  it("knows an empty party, who may control, and the plain link", () => {
    expect(partyIsEmpty(null, [])).toBe(true);
    expect(partyIsEmpty(null, [{}])).toBe(false);
    expect(partyIsEmpty({}, undefined)).toBe(false);
    expect(canControlParty(true)).toBe(false);
    expect(canControlParty(undefined)).toBe(true);
    expect(plainLink("https://h.local:8443/#party=ABC")).toBe("h.local:8443/#party=ABC");
  });
  it("holds a screen wake lock and releases it", async () => {
    const release = vi.fn(async () => {});
    const request = vi.fn(async () => ({ release }));
    const doc = { visibilityState: "visible" as const, addEventListener: vi.fn(), removeEventListener: vi.fn() };
    const stop = keepScreenAwake({ wakeLock: { request } }, doc);
    await Promise.resolve(); await Promise.resolve();
    expect(request).toHaveBeenCalledWith("screen");
    stop();
    expect(release).toHaveBeenCalled();
    expect(doc.removeEventListener).toHaveBeenCalled();
    expect(() => keepScreenAwake({}, doc)()).not.toThrow();
  });
  it("also asks the Android shell to keep the screen on, and lets go on leave", () => {
    const keepScreenOn = vi.fn();
    (globalThis as unknown as { BurrataAndroid?: unknown }).BurrataAndroid = mockAndroidPort({ keepScreenOn });
    try {
      const stop = keepScreenAwake({}, undefined);
      expect(keepScreenOn).toHaveBeenLastCalledWith(true);
      stop();
      expect(keepScreenOn).toHaveBeenLastCalledWith(false);
    } finally {
      delete (globalThis as unknown as { BurrataAndroid?: unknown }).BurrataAndroid;
    }
  });
});
