import { describe, expect, it, vi } from "vitest";
import { androidFolderPickerAvailable, pickAndroidFolder, requestBatteryExemptionIfNeeded, treeIdToPath } from "./android-folder";

describe("android folder picker bridge", () => {
  it("is unavailable without the native bridge", async () => {
    const host = {};
    expect(androidFolderPickerAvailable(host)).toBe(false);
    await expect(pickAndroidFolder(host)).rejects.toThrow();
  });
  it("resolves with the path the native side reports", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("primary:Music/Albums"))) };
    await expect(pickAndroidFolder(host)).resolves.toBe("/storage/emulated/0/Music/Albums");
  });
  it("treats a cancelled or non-absolute answer as null", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.(""))) };
    await expect(pickAndroidFolder(host)).resolves.toBeNull();
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("content://x"))) };
    await expect(pickAndroidFolder(host)).resolves.toBeNull();
  });

  it("maps document ids to paths and refuses traversal", () => {
    expect(treeIdToPath("primary:")).toBe("/storage/emulated/0");
    expect(treeIdToPath("1A2B-3C4D:Songs/Rock")).toBe("/storage/1A2B-3C4D/Songs/Rock");
    expect(treeIdToPath("primary:../data")).toBeNull();
    expect(treeIdToPath("content://x")).toBeNull();
    expect(treeIdToPath("")).toBeNull();
  });
  it("reports a missing all-files grant as an error", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("!all-files"))) };
    await expect(pickAndroidFolder(host)).rejects.toThrow(/all-files/);
  });
});

describe("battery exemption request", () => {
  it("asks only when not exempt yet, and never throws", () => {
    const ask = vi.fn();
    requestBatteryExemptionIfNeeded({ BurrataAndroid: { batteryExempt: () => false, requestBatteryExemption: ask } });
    requestBatteryExemptionIfNeeded({ BurrataAndroid: { batteryExempt: () => true, requestBatteryExemption: ask } });
    requestBatteryExemptionIfNeeded({});
    expect(ask).toHaveBeenCalledTimes(1);
  });
});
