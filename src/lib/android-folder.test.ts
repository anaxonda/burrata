import { describe, expect, it, vi } from "vitest";
import { androidFolderPickerAvailable, pickAndroidFolder } from "./android-folder";

describe("android folder picker bridge", () => {
  it("is unavailable without the native bridge", async () => {
    const host = {};
    expect(androidFolderPickerAvailable(host)).toBe(false);
    await expect(pickAndroidFolder(host)).rejects.toThrow();
  });
  it("resolves with the path the native side reports", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("/storage/emulated/0/Music"))) };
    await expect(pickAndroidFolder(host)).resolves.toBe("/storage/emulated/0/Music");
  });
  it("treats a cancelled or non-absolute answer as null", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.(""))) };
    await expect(pickAndroidFolder(host)).resolves.toBeNull();
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("content://x"))) };
    await expect(pickAndroidFolder(host)).resolves.toBeNull();
  });
});
