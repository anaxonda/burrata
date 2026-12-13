import { describe, expect, it, vi } from "vitest";
import { androidFolderPickerAvailable, pickAndroidFolder, requestBatteryExemptionIfNeeded, androidDownloadFolder, pickAndroidLibraryFolder } from "./android-folder";

describe("android folder picker bridge", () => {
  it("is unavailable without the native bridge", async () => {
    const host = {};
    expect(androidFolderPickerAvailable(host)).toBe(false);
    await expect(pickAndroidFolder(host)).rejects.toThrow();
  });
  it("resolves with the readable folder name the native side reports", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Download/Burrata"))) };
    await expect(pickAndroidFolder(host)).resolves.toBe("Download/Burrata");
  });
  it("treats a cancelled answer as null", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = { pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.(""))) };
    await expect(pickAndroidFolder(host)).resolves.toBeNull();
  });
  it("reads the saved download folder, empty when none or the bridge is missing", () => {
    expect(androidDownloadFolder({ BurrataAndroid: { exportFolder: () => "Download/Burrata" } })).toBe("Download/Burrata");
    expect(androidDownloadFolder({ BurrataAndroid: { exportFolder: () => "" } })).toBe("");
    expect(androidDownloadFolder({})).toBe("");
  });
});

describe("library folder grant", () => {
  it("asks for a library folder and resolves with its readable name", async () => {
    const host: Parameters<typeof pickAndroidLibraryFolder>[0] = {};
    host.BurrataAndroid = { pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Music/Albums"))) };
    await expect(pickAndroidLibraryFolder(host)).resolves.toBe("Music/Albums");
    await expect(pickAndroidLibraryFolder({})).rejects.toThrow();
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
