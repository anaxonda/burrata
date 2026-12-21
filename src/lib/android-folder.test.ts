import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it, vi } from "vitest";
import { androidFolderPickerAvailable, pickAndroidFolder, requestBatteryExemptionIfNeeded, androidDownloadFolder, pickAndroidLibraryFolder, addAndroidLibraryFolder, grantAndroidMusicFolder } from "./android-folder";

describe("android folder picker bridge", () => {
  it("is unavailable without the native bridge", async () => {
    const host = {};
    expect(androidFolderPickerAvailable(host)).toBe(false);
    await expect(pickAndroidFolder(host)).rejects.toThrow();
  });
  it("resolves with the readable folder name the native side reports", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Download/Burrata"))) });
    await expect(pickAndroidFolder(host)).resolves.toBe("Download/Burrata");
  });
  it("treats a cancelled answer as null", async () => {
    const host: Parameters<typeof pickAndroidFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.(""))) });
    await expect(pickAndroidFolder(host)).resolves.toBeNull();
  });
  it("reads the saved download folder, empty when none or the bridge is missing", async () => {
    expect(await androidDownloadFolder({ BurrataAndroid: mockAndroidPort({ exportFolder: () => "Download/Burrata" }) })).toBe("Download/Burrata");
    expect(await androidDownloadFolder({ BurrataAndroid: mockAndroidPort({ exportFolder: () => "" }) })).toBe("");
    expect(await androidDownloadFolder({})).toBe("");
  });
});

describe("library folder grant", () => {
  it("asks for a library folder and resolves with its readable name", async () => {
    const host: Parameters<typeof pickAndroidLibraryFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Music/Albums"))) });
    await expect(pickAndroidLibraryFolder(host)).resolves.toBe("Music/Albums");
    await expect(pickAndroidLibraryFolder({})).rejects.toThrow();
  });
});

describe("add a library folder", () => {
  it("grants the folder, then imports in batches until nothing is left", async () => {
    const host: Parameters<typeof pickAndroidLibraryFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Music"))) });
    const batches = [{ imported: 100, failed: 1, remaining: 40 }, { imported: 40, failed: 0, remaining: 0 }];
    const call = vi.fn(async (tool: string) => (tool === "list_saf_library_folders" ? { items: [{ id: "f1", label: "Music" }] } : batches.shift()));
    const seen: number[] = [];
    const done = await addAndroidLibraryFolder(call as never, (p) => seen.push(p.imported), host);
    expect(done).toEqual({ label: "Music", imported: 140, failed: 1, remaining: 0 });
    expect(seen).toEqual([100, 140]);
  });
  it("stops when a batch imports nothing, and does nothing when cancelled", async () => {
    const host: Parameters<typeof pickAndroidLibraryFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.(""))) });
    expect(await addAndroidLibraryFolder(vi.fn() as never, undefined, host)).toBeNull();
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Music"))) });
    const call = vi.fn(async (tool: string) => (tool === "list_saf_library_folders" ? { items: [{ id: "f1", label: "Music" }] } : { imported: 0, failed: 3, remaining: 3 }));
    const done = await addAndroidLibraryFolder(call as never, undefined, host);
    expect(done?.imported).toBe(0);
    expect(call).toHaveBeenCalledTimes(2);
  });
});

describe("grant a music folder as a root", () => {
  it("returns the saf: root id without importing anything", async () => {
    const host: Parameters<typeof pickAndroidLibraryFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Music"))) });
    const call = vi.fn(async () => ({ items: [{ id: "f1", label: "Music" }] }));
    expect(await grantAndroidMusicFolder(call as never, host)).toEqual({ rootId: "saf:f1", label: "Music" });
    expect(call).toHaveBeenCalledTimes(1);
  });
  it("does nothing when the picker is cancelled and fails when the grant is missing", async () => {
    const host: Parameters<typeof pickAndroidLibraryFolder>[0] = {};
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.(""))) });
    expect(await grantAndroidMusicFolder(vi.fn() as never, host)).toBeNull();
    host.BurrataAndroid = mockAndroidPort({ pickLibraryFolder: vi.fn(() => queueMicrotask(() => host.__burrataFolderPicked?.("Music"))) });
    await expect(grantAndroidMusicFolder((async () => ({ items: [] })) as never, host)).rejects.toThrow("not granted");
  });
});

describe("battery exemption request", () => {
  it("asks only when not exempt yet, and never throws", async () => {
    const ask = vi.fn();
    await requestBatteryExemptionIfNeeded({ BurrataAndroid: mockAndroidPort({ batteryExempt: () => false, requestBatteryExemption: ask }) });
    await requestBatteryExemptionIfNeeded({ BurrataAndroid: mockAndroidPort({ batteryExempt: () => true, requestBatteryExemption: ask }) });
    await requestBatteryExemptionIfNeeded({});
    expect(ask).toHaveBeenCalledTimes(1);
  });
});
